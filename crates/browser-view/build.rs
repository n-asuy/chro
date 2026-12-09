//! Compress local WebView bundles without changing their source bytes.
use std::{env, fs, io::Write as _, path::PathBuf};

fn main() {
    // Only the native surface embeds the bundles.
    if env::var_os("CARGO_FEATURE_NATIVE_SURFACE").is_none() {
        return;
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    for name in [
        "codemirror.js",
        "codemirror.css",
        "excalidraw.js",
        "excalidraw.css",
        "pdf.js",
        "pdf-worker.js",
    ] {
        let source = PathBuf::from("assets").join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder
            .write_all(&fs::read(source).expect("read WebView asset"))
            .expect("compress WebView asset");
        fs::write(
            output.join(format!("{name}.zlib")),
            encoder.finish().expect("finish WebView asset"),
        )
        .expect("write compressed WebView asset");
    }
}
