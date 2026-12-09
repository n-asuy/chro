//! Native image attachments that preserve file URLs and every clipboard item.
//! The pasteboard and picker calls live in `host::composer_io`; this module
//! keeps the pure classification of pasteboard file URLs.

#[cfg(any(target_os = "macos", test))]
pub(crate) fn clipboard_bitmap_fallback(file_url: Option<&str>) -> bool {
    file_url.and_then(clipboard_file_url).is_none()
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn clipboard_file_url(value: &str) -> Option<std::path::PathBuf> {
    let url = url::Url::parse(value).ok()?;
    let path = url.to_file_path().ok()?;
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "svg"
            | "bmp"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "avif"
            | "ico"
    )
    .then_some(path)
}

#[cfg(test)]
mod tests {
    fn file_url(name: &str) -> String {
        url::Url::from_file_path(std::env::temp_dir().join(name))
            .unwrap()
            .into()
    }

    #[test]
    fn bitmap_fallback_keeps_raw_items_but_does_not_duplicate_image_files() {
        assert!(super::clipboard_bitmap_fallback(None));
        assert!(!super::clipboard_bitmap_fallback(Some(&file_url(
            "image.png"
        ))));
        assert!(super::clipboard_bitmap_fallback(Some(&file_url(
            "notes.txt"
        ))));
    }

    #[test]
    fn clipboard_file_urls_decode_names_and_reject_non_images() {
        let encoded = file_url("one image.PNG");
        assert!(encoded.contains("one%20image.PNG"));
        assert_eq!(
            super::clipboard_file_url(&encoded),
            Some(std::env::temp_dir().join("one image.PNG"))
        );
        assert!(super::clipboard_file_url(&file_url("notes.txt")).is_none());
        assert!(super::clipboard_file_url("https://example.test/image.png").is_none());
        let paths = [file_url("a.png"), file_url("b.heic")]
            .iter()
            .filter_map(|url| super::clipboard_file_url(url))
            .collect::<Vec<_>>();
        assert_eq!(paths.len(), 2);
    }
}
