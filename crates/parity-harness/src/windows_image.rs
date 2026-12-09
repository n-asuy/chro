//! File-backed PE import and resource inspection for release artifacts.
use anyhow::{bail, ensure, Context, Result};

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&self, offset: usize, length: usize) -> Result<&[u8]> {
        let end = offset.checked_add(length).context("PE offset overflow")?;
        self.0.get(offset..end).context("truncated PE image")
    }
    fn u16(&self, offset: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(offset, 2)?.try_into()?))
    }
    fn u32(&self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(offset, 4)?.try_into()?))
    }
}

struct Section {
    address: u32,
    raw_size: u32,
    raw_offset: u32,
}

struct Image<'a> {
    reader: Reader<'a>,
    optional: usize,
    optional_size: usize,
    directories: usize,
    sections: Vec<Section>,
}

impl<'a> Image<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let reader = Reader(bytes);
        ensure!(
            bytes.len() >= 64 && reader.u16(0)? == 0x5a4d,
            "not a PE image (missing MZ header)"
        );
        let pe = reader.u32(0x3c)? as usize;
        ensure!(
            pe.checked_add(24).is_some_and(|end| end <= bytes.len()) && reader.u32(pe)? == 0x4550,
            "not a PE image (missing PE signature)"
        );
        let optional = pe.checked_add(24).context("PE header overflow")?;
        let optional_size = usize::from(reader.u16(pe + 20)?);
        let directories = match reader.u16(optional)? {
            0x10b => 0x60,
            0x20b => 0x70,
            _ => bail!("unsupported PE optional header"),
        };
        reader.bytes(optional, optional_size)?;
        let table = optional
            .checked_add(optional_size)
            .context("PE section table overflow")?;
        let mut sections = Vec::new();
        for index in 0..usize::from(reader.u16(pe + 6)?) {
            let section = table
                .checked_add(index * 40)
                .context("PE section overflow")?;
            reader.bytes(section, 40)?;
            sections.push(Section {
                address: reader.u32(section + 12)?,
                raw_size: reader.u32(section + 16)?,
                raw_offset: reader.u32(section + 20)?,
            });
        }
        Ok(Self {
            reader,
            optional,
            optional_size,
            directories,
            sections,
        })
    }

    fn directory(&self, index: usize) -> Result<(u32, u32)> {
        let offset = self.directories + index * 8;
        ensure!(
            offset + 8 <= self.optional_size,
            "missing PE data directory"
        );
        Ok((
            self.reader.u32(self.optional + offset)?,
            self.reader.u32(self.optional + offset + 4)?,
        ))
    }

    fn offset(&self, rva: u32, length: usize) -> Result<usize> {
        for section in &self.sections {
            let Some(delta) = rva.checked_sub(section.address) else {
                continue;
            };
            if (delta as usize)
                .checked_add(length)
                .is_some_and(|end| end <= section.raw_size as usize)
            {
                let offset = (section.raw_offset as usize)
                    .checked_add(delta as usize)
                    .context("PE file offset overflow")?;
                self.reader.bytes(offset, length)?;
                return Ok(offset);
            }
        }
        bail!("PE directory RVA is outside file-backed sections")
    }

    fn text(&self, rva: u32) -> Result<String> {
        let mut name = Vec::new();
        for index in 0..1024 {
            let rva = rva.checked_add(index).context("PE string RVA overflow")?;
            let byte = self.reader.bytes(self.offset(rva, 1)?, 1)?[0];
            if byte == 0 {
                return String::from_utf8(name).context("invalid PE import name");
            }
            ensure!(byte.is_ascii(), "non-ASCII PE import name");
            name.push(byte);
        }
        bail!("unterminated PE import name")
    }
}

fn imported_dll_names(bytes: &[u8]) -> Result<Vec<String>> {
    let image = Image::parse(bytes)?;
    let (rva, size) = image.directory(1)?;
    if rva == 0 {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for index in 0..size / 20 {
        let entry_rva = rva
            .checked_add(index * 20)
            .context("PE import directory overflow")?;
        let entry = image.offset(entry_rva, 20)?;
        if image.reader.bytes(entry, 20)?.iter().all(|byte| *byte == 0) {
            return Ok(names);
        }
        let name = image.reader.u32(entry + 12)?;
        ensure!(name != 0, "PE import has no name");
        names.push(image.text(name)?);
    }
    bail!("unterminated PE import directory")
}

fn redist_crt_imports(bytes: &[u8]) -> Result<Vec<String>> {
    Ok(imported_dll_names(bytes)?
        .into_iter()
        .filter(|name| {
            let name = name.to_ascii_lowercase();
            name.starts_with("api-ms-win-crt-")
                || ["vcruntime", "msvcp", "concrt"].iter().any(|prefix| {
                    name.strip_prefix(prefix)
                        .and_then(|suffix| suffix.chars().next())
                        .is_some_and(|character| character.is_ascii_digit())
                })
        })
        .collect())
}

fn resource_types(bytes: &[u8]) -> Result<Vec<u32>> {
    let image = Image::parse(bytes)?;
    let (rva, _) = image.directory(2)?;
    if rva == 0 {
        return Ok(Vec::new());
    }
    let root = image.offset(rva, 16)?;
    let count =
        usize::from(image.reader.u16(root + 12)?) + usize::from(image.reader.u16(root + 14)?);
    let mut types = Vec::new();
    for index in 0..count {
        let entry_rva = rva
            .checked_add((16 + index * 8) as u32)
            .context("PE resource directory overflow")?;
        let entry = image.offset(entry_rva, 8)?;
        let name = image.reader.u32(entry)?;
        if name & 0x80000000 == 0 {
            types.push(name);
        }
    }
    Ok(types)
}

pub(crate) fn verify(bytes: &[u8], desktop_resources: bool) -> Result<()> {
    let imports = redist_crt_imports(bytes)?;
    ensure!(
        imports.is_empty(),
        "redistributable C runtime imports: {}",
        imports.join(", ")
    );
    if desktop_resources {
        let types = resource_types(bytes)?;
        ensure!(
            types.contains(&3) && types.contains(&16),
            "desktop icon or version resource is missing"
        );
        // RT_MANIFEST: without it Windows binds Common Controls v5, which
        // lacks TaskDialogIndirect, and the process fails to load.
        ensure!(
            types.contains(&24),
            "desktop application manifest is missing"
        );
        let image = Image::parse(bytes)?;
        ensure!(
            image.reader.u16(image.optional + 68)? == 2,
            "desktop executable has a console subsystem"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn u32_at(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn image(dll: &str, magic: u16) -> Vec<u8> {
        let mut bytes = vec![0; 0x1400];
        u16_at(&mut bytes, 0, 0x5a4d);
        u32_at(&mut bytes, 0x3c, 0x80);
        u32_at(&mut bytes, 0x80, 0x4550);
        u16_at(&mut bytes, 0x86, 1);
        u16_at(&mut bytes, 0x94, 0xf0);
        u16_at(&mut bytes, 0x98, magic);
        u16_at(&mut bytes, 0x98 + 68, 2);
        let directories = if magic == 0x20b { 0x70 } else { 0x60 };
        u32_at(&mut bytes, 0x98 + directories + 8, 0x400);
        u32_at(&mut bytes, 0x98 + directories + 12, 40);
        let section = 0x98 + 0xf0;
        for (offset, value) in [(8, 0x1000), (12, 0x400), (16, 0x1000), (20, 0x400)] {
            u32_at(&mut bytes, section + offset, value);
        }
        u32_at(&mut bytes, 0x40c, 0x440);
        bytes[0x440..0x440 + dll.len()].copy_from_slice(dll.as_bytes());
        bytes
    }

    #[test]
    fn extracts_import_names_from_both_pe_formats() {
        for magic in [0x10b, 0x20b] {
            assert_eq!(
                imported_dll_names(&image("KERNEL32.dll", magic)).unwrap(),
                ["KERNEL32.dll"]
            );
        }
    }

    #[test]
    fn rejects_images_without_valid_headers_or_file_backed_imports() {
        assert!(imported_dll_names(&[0; 64])
            .unwrap_err()
            .to_string()
            .contains("not a PE image"));
        let mut bytes = image("KERNEL32.dll", 0x20b);
        u32_at(&mut bytes, 0x80, 0);
        assert!(imported_dll_names(&bytes)
            .unwrap_err()
            .to_string()
            .contains("not a PE image"));
        let mut bytes = image("KERNEL32.dll", 0x20b);
        u32_at(&mut bytes, 0x98 + 0x70 + 8, 0x80000000);
        assert!(imported_dll_names(&bytes).is_err());
    }

    #[test]
    fn rejects_redistributable_runtime_imports() {
        for dll in [
            "VCRUNTIME140.dll",
            "vcruntime140_1.dll",
            "MSVCP140.dll",
            "concrt140.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
        ] {
            let bytes = image(dll, 0x20b);
            assert_eq!(redist_crt_imports(&bytes).unwrap(), [dll]);
            assert!(verify(&bytes, false).is_err());
        }
    }

    #[test]
    fn accepts_static_images_using_only_os_libraries() {
        let bytes = image("KERNEL32.dll", 0x20b);
        assert!(redist_crt_imports(&bytes).unwrap().is_empty());
        verify(&bytes, false).unwrap();
    }

    #[test]
    fn desktop_images_require_icon_version_and_manifest_resources() {
        for magic in [0x10b, 0x20b] {
            let mut bytes = image("KERNEL32.dll", magic);
            assert!(resource_types(&bytes).unwrap().is_empty());
            assert!(verify(&bytes, true).is_err());
            let directories = if magic == 0x20b { 0x70 } else { 0x60 };
            u32_at(&mut bytes, 0x98 + directories + 16, 0x480);
            u32_at(&mut bytes, 0x98 + directories + 20, 40);
            u16_at(&mut bytes, 0x480 + 14, 3);
            u32_at(&mut bytes, 0x480 + 16, 3);
            u32_at(&mut bytes, 0x480 + 24, 16);
            u32_at(&mut bytes, 0x480 + 32, 24);
            assert_eq!(resource_types(&bytes).unwrap(), [3, 16, 24]);
            verify(&bytes, true).unwrap();
            u16_at(&mut bytes, 0x98 + 68, 3);
            assert!(verify(&bytes, true)
                .unwrap_err()
                .to_string()
                .contains("console subsystem"));
            u16_at(&mut bytes, 0x98 + 68, 2);
            // Without the manifest Windows binds Common Controls v5 and the
            // app fails to load (TaskDialogIndirect is missing).
            u32_at(&mut bytes, 0x480 + 32, 16);
            assert!(verify(&bytes, true)
                .unwrap_err()
                .to_string()
                .contains("manifest"));
            u32_at(&mut bytes, 0x480 + 32, 24);
            u32_at(&mut bytes, 0x480 + 24, 24);
            assert!(verify(&bytes, true).is_err());
        }
    }
}
