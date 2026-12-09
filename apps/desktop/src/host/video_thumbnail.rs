//! Video poster frames for the gallery (`Media::video_thumbnail`): Quick
//! Look on macOS and the shell thumbnail cache on Windows.

#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
pub(crate) fn render_gallery_video_thumbnail_blocking(
    relative_path: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let relative_path = PathBuf::from(relative_path);
    let extension = relative_path
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric())
        })
        .unwrap_or("mp4");
    let directory = tempfile::Builder::new()
        .prefix("chro-gallery-video-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let input = directory.path().join(format!("source.{extension}"));
    let output = directory.path().join("thumbnail");
    std::fs::write(&input, bytes).map_err(|error| error.to_string())?;
    std::fs::create_dir(&output).map_err(|error| error.to_string())?;
    let result = process::std_command("/usr/bin/qlmanage")
        .args(["-t", "-s", "512", "-o"])
        .arg(&output)
        .arg(&input)
        .output()
        .map_err(|error| error.to_string())?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        return Err(format!(
            "Quick Look thumbnail failed ({}): {}",
            result.status,
            detail.trim()
        ));
    }
    let thumbnail = std::fs::read_dir(&output)
        .map_err(|error| error.to_string())?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
        })
        .ok_or_else(|| "Quick Look did not produce a PNG thumbnail".to_string())?;
    let thumbnail = std::fs::read(thumbnail).map_err(|error| error.to_string())?;
    if thumbnail.len() > 32 * 1024 * 1024 {
        return Err("Quick Look thumbnail exceeded 32 MiB".into());
    }
    Ok(thumbnail)
}

#[cfg(target_os = "windows")]
pub(crate) fn render_gallery_video_thumbnail_blocking(
    relative_path: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    use std::io::Cursor;
    use std::mem::size_of;

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
        SIIGBF_THUMBNAILONLY,
    };

    struct ComApartment(bool);
    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with this thread's successful CoInitializeEx.
                unsafe { CoUninitialize() };
            }
        }
    }

    let relative_path = PathBuf::from(relative_path);
    let extension = relative_path
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric())
        })
        .unwrap_or("mp4");
    let directory = tempfile::Builder::new()
        .prefix("chro-gallery-video-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let input = directory.path().join(format!("source.{extension}"));
    std::fs::write(&input, bytes).map_err(|error| error.to_string())?;

    // SAFETY: this blocking worker owns its COM apartment. RPC_E_CHANGED_MODE
    // means a caller already initialized the thread in another apartment; the
    // Shell API remains usable and must not be balanced by CoUninitialize here.
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if initialized.is_err() && initialized != RPC_E_CHANGED_MODE {
        return Err(format!(
            "initialize Windows thumbnail COM apartment: {initialized:?}"
        ));
    }
    let _apartment = ComApartment(initialized.is_ok());
    let path = HSTRING::from(input.as_os_str().to_string_lossy().as_ref());
    // SAFETY: the path is a live, local temporary file and the requested COM
    // interface is the documented Shell thumbnail factory.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(&path, None) }.map_err(|error| error.to_string())?;
    let bitmap = unsafe {
        factory.GetImage(
            SIZE { cx: 512, cy: 512 },
            SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
        )
    }
    .map_err(|error| error.to_string())?;

    let result = (|| {
        let mut metadata = BITMAP::default();
        // SAFETY: metadata has the exact BITMAP layout and bitmap is owned
        // until the conversion closure completes.
        let copied = unsafe {
            GetObjectW(
                HGDIOBJ::from(bitmap),
                size_of::<BITMAP>() as i32,
                Some((&mut metadata as *mut BITMAP).cast()),
            )
        };
        if copied != size_of::<BITMAP>() as i32 {
            return Err("Windows Shell returned invalid thumbnail metadata".to_string());
        }
        let width = u32::try_from(metadata.bmWidth)
            .map_err(|_| "Windows thumbnail width is invalid".to_string())?;
        let height = metadata.bmHeight.unsigned_abs();
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err("Windows thumbnail dimensions are invalid".into());
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|length| *length <= 64 * 1024 * 1024)
            .ok_or_else(|| "Windows thumbnail is too large".to_string())?;
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative height requests a top-down bitmap, avoiding a second
                // whole-image row reversal.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: byte_len as u32,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        let mut bgra = vec![0u8; byte_len];
        // A memory DC is sufficient for GetDIBits and avoids borrowing any
        // foreground window's device context.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("create Windows thumbnail device context failed".into());
        }
        let rows = unsafe {
            GetDIBits(
                dc,
                bitmap,
                0,
                height,
                Some(bgra.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        // SAFETY: dc came from CreateCompatibleDC above and is no longer used.
        unsafe {
            let _ = DeleteDC(dc);
        }
        if rows != height as i32 {
            return Err("Windows Shell thumbnail pixel extraction failed".into());
        }
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        let image = image::RgbaImage::from_raw(width, height, bgra)
            .ok_or_else(|| "Windows thumbnail pixel buffer is invalid".to_string())?;
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        if png.get_ref().len() > 32 * 1024 * 1024 {
            return Err("Windows thumbnail exceeded 32 MiB".into());
        }
        Ok(png.into_inner())
    })();
    // SAFETY: bitmap came from IShellItemImageFactory::GetImage and is not
    // used after this call.
    unsafe {
        let _ = DeleteObject(HGDIOBJ::from(bitmap));
    }
    result
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn render_gallery_video_thumbnail_blocking(
    _relative_path: &str,
    _bytes: &[u8],
) -> Result<Vec<u8>, String> {
    Err("video thumbnail extraction is unavailable on this platform".into())
}
