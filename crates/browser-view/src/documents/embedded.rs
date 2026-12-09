//! Viewer bundles compiled into the binary, decoded only when a document that
//! inlines them is built.
use std::{
    io::Read as _,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::SurfaceAsset;

static DECODE_COUNT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn decode_count() -> usize {
    DECODE_COUNT.load(Ordering::Relaxed)
}

macro_rules! compressed {
    ($file:literal) => {
        &include_bytes!(concat!(env!("OUT_DIR"), "/", $file, ".zlib"))[..]
    };
}

pub(super) fn text(asset: SurfaceAsset) -> String {
    let compressed: &[u8] = match asset {
        SurfaceAsset::CodeEditor => compressed!("codemirror.js"),
        SurfaceAsset::CodeEditorStyles => compressed!("codemirror.css"),
        SurfaceAsset::Drawing => compressed!("excalidraw.js"),
        SurfaceAsset::DrawingStyles => compressed!("excalidraw.css"),
        SurfaceAsset::PdfViewer => compressed!("pdf.js"),
        SurfaceAsset::PdfWorker => compressed!("pdf-worker.js"),
    };
    let mut text = String::new();
    flate2::read::ZlibDecoder::new(compressed)
        .read_to_string(&mut text)
        .expect("bundled surface asset must decode as UTF-8");
    DECODE_COUNT.fetch_add(1, Ordering::Relaxed);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_are_byte_identical_after_decompression() {
        for (asset, original) in [
            (
                SurfaceAsset::CodeEditor,
                include_str!("../../assets/codemirror.js"),
            ),
            (
                SurfaceAsset::CodeEditorStyles,
                include_str!("../../assets/codemirror.css"),
            ),
            (
                SurfaceAsset::Drawing,
                include_str!("../../assets/excalidraw.js"),
            ),
            (
                SurfaceAsset::DrawingStyles,
                include_str!("../../assets/excalidraw.css"),
            ),
            (SurfaceAsset::PdfViewer, include_str!("../../assets/pdf.js")),
            (
                SurfaceAsset::PdfWorker,
                include_str!("../../assets/pdf-worker.js"),
            ),
        ] {
            assert_eq!(text(asset).as_bytes(), original.as_bytes(), "{asset:?}");
        }
    }
}
