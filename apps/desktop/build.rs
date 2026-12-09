//! Embed desktop identity into the Windows executable on every build.
use std::{env, fs, path::PathBuf};

mod build_support;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=packaging/assets/icon.ico.b64");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon = output.join("chro.ico");
    let encoded = fs::read_to_string("packaging/assets/icon.ico.b64").unwrap();
    fs::write(&icon, build_support::decode_icon(&encoded).unwrap()).unwrap();
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numeric = version.split('-').next().unwrap().replace('.', ",") + ",0";
    let resource = output.join("chro.rc");
    fs::write(
        &resource,
        format!(
            r#"
1 ICON "{}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Chro\0"
      VALUE "FileDescription", "Chro\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "chro-gpui\0"
      VALUE "OriginalFilename", "chro-gpui.exe\0"
      VALUE "ProductName", "Chro\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
            icon.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    embed_resource::compile(resource, embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
