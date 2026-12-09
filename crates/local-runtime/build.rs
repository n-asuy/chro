fn main() {
    println!("cargo:rerun-if-changed=src/cloud/credential_log.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/cloud/credential_log.c")
            .warnings(true)
            .flag("-Werror")
            .compile("credential_log");
    }
}
