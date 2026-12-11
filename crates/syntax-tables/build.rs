use std::{env, fs, path::PathBuf};

// compile_tables.py reads this crate's external scanner source from the
// Cargo registry; the dependency exists so Cargo downloads it.
use arborium_cmake as _;

fn main() {
    println!("cargo:rerun-if-changed=compile_tables.py");
    println!("cargo:rerun-if-changed=grammars.json");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let host = env::var("HOST").expect("Cargo sets HOST");
    let tool = cc::Build::new()
        .target(&host)
        .host(&host)
        .opt_level(0)
        .debug(false)
        .warnings(false)
        .get_compiler();
    let mut compiler = vec![tool.path().to_string_lossy().into_owned()];
    compiler.extend(tool.args().iter().map(|a| a.to_string_lossy().into_owned()));
    let mut command = process::std_command("python3");
    command
        // MSVC discovery supplies INCLUDE, LIB and PATH on the Tool itself.
        // The Python host extractor must inherit them just like cc::Build.
        .envs(tool.env().iter().cloned())
        .arg("compile_tables.py")
        .arg("--output")
        .arg(&output)
        .arg("--compiler")
        .arg(serde_json::to_string(&compiler).expect("compiler arguments serialize"))
        .arg("--target-endian")
        .arg(env::var("CARGO_CFG_TARGET_ENDIAN").expect("Cargo sets target endianness"));
    if tool.is_like_msvc() {
        command.arg("--msvc-host");
    }
    if env::var_os("CARGO_FEATURE_COMPRESSED").is_none() {
        command.arg("--scanner-only");
    }
    assert!(command
        .status()
        .expect("Python 3 is required to pack parser tables")
        .success());
    let files: Vec<PathBuf> = serde_json::from_slice(
        &fs::read(output.join("files.json")).expect("read generated parser list"),
    )
    .expect("generated parser list is valid JSON");
    cc::Build::new()
        .files(files)
        .include(output.join("cmake-scanner"))
        .opt_level_str("z")
        .debug(false)
        .warnings(false)
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-unused-but-set-variable")
        .flag_if_supported("-Wno-trigraphs")
        .compile("compact_syntax");
}
