//! Where an image written into a conversation message is loaded from.
//!
//! Images the user attached live in the task's `.chro-context/` directory and
//! resolve through image metadata into a thumbnail. Anything else is an image
//! the agent wrote into its reply: web and inline images load as written, and
//! a local path is resolved like any other path reference, then served by the
//! backend.

const ATTACHMENT_DIR: &str = ".chro-context/";

/// A web or inline image, loaded as written.
pub(in crate::shell) fn remote_image_source(src: &str) -> Option<&str> {
    let trimmed = src.trim();
    let lowercase = trimmed.get(..11).unwrap_or(trimmed).to_ascii_lowercase();
    ["http://", "https://", "data:image/"]
        .iter()
        .any(|scheme| lowercase.starts_with(scheme))
        .then_some(trimmed)
}

/// The canonical `.chro-context/<file>` path of an image the user attached.
///
/// The agent receives attachments as absolute worktree paths and echoes them
/// back in the user message, so both spellings name the same attachment.
pub(in crate::shell) fn attached_image_path(src: &str) -> Option<String> {
    if remote_image_source(src).is_some() {
        return None;
    }
    let src = src.trim();
    let start = src.rfind(ATTACHMENT_DIR)?;
    let file_name = &src[start + ATTACHMENT_DIR.len()..];
    let at_segment_start = start == 0 || src[..start].ends_with('/');
    (at_segment_start && !file_name.is_empty() && !file_name.contains('/'))
        .then(|| src[start..].to_string())
}

/// An absolute image can be requested directly; the file request checks its
/// existence. Relative and home-relative paths still need server resolution.
pub(in crate::shell) fn absolute_image_target(src: &str) -> Option<backend_protocol::PathProbe> {
    let path = src.trim();
    let bytes = path.as_bytes();
    let absolute = (path.starts_with('/') && !path.starts_with("//"))
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'));
    absolute.then(|| backend_protocol::PathProbe {
        exists: true,
        kind: Some("file".into()),
        absolute_path: Some(path.into()),
        root: None,
        relative_path: None,
        line: None,
        column: None,
    })
}

/// The backend URL of a local image the server resolved, or nothing when the
/// reference is missing or names a directory.
pub(in crate::shell) fn local_image_source(probe: &backend_protocol::PathProbe) -> Option<String> {
    if probe.kind.as_deref() != Some("file") {
        return None;
    }
    let absolute_path = probe.absolute_path.as_deref()?;
    crate::services::backend::resource_path(|origin| {
        backend_protocol::client::workspace_binary_file_url(origin, absolute_path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(kind: &str, absolute_path: &str) -> backend_protocol::PathProbe {
        backend_protocol::PathProbe {
            exists: true,
            kind: Some(kind.into()),
            absolute_path: Some(absolute_path.into()),
            root: None,
            relative_path: None,
            line: None,
            column: None,
        }
    }

    #[test]
    fn absolute_images_target_the_file_without_a_probe() {
        for path in [
            "/tmp/shots/before.png",
            r"C:\Users\alice\shot.png",
            "D:/shots/after.png",
        ] {
            let target = absolute_image_target(path).unwrap();
            assert_eq!(target.absolute_path.as_deref(), Some(path));
            assert_eq!(target.kind.as_deref(), Some("file"));
        }
        for path in [
            "docs/figure.svg",
            "./figure.svg",
            "~/shots/before.png",
            "//cdn.example.com/a.png",
        ] {
            assert!(absolute_image_target(path).is_none(), "{path}");
        }
    }

    #[test]
    fn web_and_inline_images_load_as_written() {
        assert_eq!(
            remote_image_source(" https://example.com/a.png "),
            Some("https://example.com/a.png")
        );
        assert_eq!(
            remote_image_source("HTTP://example.com/a.png"),
            Some("HTTP://example.com/a.png")
        );
        assert_eq!(
            remote_image_source("data:image/png;base64,AAAA"),
            Some("data:image/png;base64,AAAA")
        );
    }

    #[test]
    fn local_paths_are_left_to_the_server() {
        assert_eq!(remote_image_source("/tmp/shots/before.png"), None);
        assert_eq!(remote_image_source("docs/figure.svg"), None);
        assert_eq!(remote_image_source("javascript:alert(1)"), None);
        assert_eq!(remote_image_source("data:text/html,x"), None);
    }

    #[test]
    fn the_canonical_attachment_path_is_kept() {
        assert_eq!(
            attached_image_path(".chro-context/abc.png").as_deref(),
            Some(".chro-context/abc.png")
        );
    }

    #[test]
    fn an_attachment_is_recovered_from_an_absolute_worktree_path() {
        assert_eq!(
            attached_image_path("/var/folders/T/worktrees/ch/f8dd-task/.chro-context/abc.png")
                .as_deref(),
            Some(".chro-context/abc.png")
        );
        assert_eq!(
            attached_image_path("C:/wt/task/.chro-context/abc.png").as_deref(),
            Some(".chro-context/abc.png")
        );
    }

    #[test]
    fn only_a_file_directly_in_the_attachment_dir_is_an_attachment() {
        assert_eq!(attached_image_path("/tmp/shots/before.png"), None);
        assert_eq!(
            attached_image_path("/wt/.chro-context/nested/abc.png"),
            None
        );
        assert_eq!(attached_image_path("/wt/my.chro-context/abc.png"), None);
        assert_eq!(attached_image_path("/wt/.chro-context/"), None);
        assert_eq!(
            attached_image_path("https://example.com/.chro-context/abc.png"),
            None
        );
    }

    #[test]
    fn conversation_svg_uses_the_image_endpoint_and_attachment_decoder() {
        let path = "/tmp/shots/diagram.svg";
        let target = absolute_image_target(path).unwrap();
        assert_eq!(
            local_image_source(&target).as_deref(),
            Some("/rpc/filesystem/workspace-binary-file?abs_path=%2Ftmp%2Fshots&relative_path=diagram.svg")
        );
        let mime = crate::shell::image_mime_type(std::path::Path::new(path)).unwrap();
        assert!(matches!(
            crate::shell::image_format_for_mime(mime),
            gpui::ImageFormat::Svg
        ));
    }

    #[test]
    fn a_resolved_file_is_served_through_the_workspace_binary_endpoint() {
        let path = local_image_source(&probe("file", "/tmp/shots/a.png")).unwrap();
        assert_eq!(
            path,
            "/rpc/filesystem/workspace-binary-file?abs_path=%2Ftmp%2Fshots&relative_path=a.png"
        );
    }

    #[test]
    fn a_directory_or_an_unresolved_reference_has_nothing_to_show() {
        assert_eq!(local_image_source(&probe("directory", "/tmp/shots")), None);
        let mut unresolved = probe("file", "/tmp/a.png");
        unresolved.absolute_path = None;
        assert_eq!(local_image_source(&unresolved), None);
    }
}
