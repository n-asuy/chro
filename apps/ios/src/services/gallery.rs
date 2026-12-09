//! The media of a project or a run (SwiftUI app: ChroServices
//! `GalleryService`, ChroDomain `GalleryMedia`; gallery/gallery-panel.tsx).
use super::checkout::{CheckoutScope, PanelCalls};
use super::Client;
use crate::api::ApiError;
use mobile_link::client::HttpMethod;
use server_contract::MediaEnvelope;

/// Renderable media the gallery lists (files/media-types.ts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

/// One file of `GET …/media`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaItem {
    /// Path relative to the checkout root.
    pub relative_path: String,
    pub kind: MediaKind,
    pub size: Option<u64>,
    /// RFC 3339, as the server sent it.
    pub modified_at: Option<String>,
}

impl MediaItem {
    pub fn name(&self) -> &str {
        crate::services::files::file_name(&self.relative_path)
    }
}

/// A media listing; `truncated` when the server capped it at the limit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaListing {
    pub items: Vec<MediaItem>,
    pub truncated: bool,
}

/// The server-side cap the gallery asks for.
pub const LIMIT: usize = 2000;
/// Smallest tile edge; columns follow the width.
pub const MINIMUM_TILE: f32 = 160.;
pub const GAP: f32 = 12.;

pub fn truncation_notice() -> String {
    format!("Showing the {LIMIT} most recent items. More exist on disk.")
}

/// The header count: `N`, or `N+` when the listing was capped.
pub fn count_label(listing: &MediaListing) -> String {
    format!(
        "{}{}",
        listing.items.len(),
        if listing.truncated { "+" } else { "" }
    )
}

/// Columns that fit `width` with tiles of at least `MINIMUM_TILE`.
pub fn columns(width: f32) -> usize {
    if width <= 0. {
        return 1;
    }
    (((width + GAP) / (MINIMUM_TILE + GAP)).floor() as usize).max(1)
}

#[derive(Clone)]
pub struct GalleryService {
    calls: PanelCalls,
}

impl GalleryService {
    pub fn new(calls: PanelCalls) -> Self {
        Self { calls }
    }

    pub fn client(&self) -> &Client {
        self.calls.client()
    }

    /// `GET /rpc/projects/:id/media` or `/rpc/task-runs/:id/media?limit=`:
    /// renderable images and videos, newest modified first.
    pub async fn media(
        &self,
        scope: &CheckoutScope,
        limit: usize,
    ) -> Result<MediaListing, ApiError> {
        let mut segments = self.calls.base(scope).await?;
        segments.push("media".into());
        let limit = limit.to_string();
        let envelope: MediaEnvelope = self
            .calls
            .json(
                HttpMethod::Get,
                &segments,
                &[("limit", limit.as_str())],
                None,
            )
            .await?;
        Ok(MediaListing {
            truncated: envelope.truncated,
            items: envelope
                .items
                .into_iter()
                .map(|item| MediaItem {
                    kind: if item.kind == "video" {
                        MediaKind::Video
                    } else {
                        MediaKind::Image
                    },
                    relative_path: item.relative_path,
                    size: item.size,
                    modified_at: item.modified_at,
                })
                .collect(),
        })
    }

    /// A media file's bytes for its tile.
    pub async fn media_data(
        &self,
        scope: &CheckoutScope,
        path: &str,
    ) -> Result<(Vec<u8>, String), ApiError> {
        let mut segments = self.calls.base(scope).await?;
        segments.push("binary-file".into());
        self.calls
            .bytes(&segments, &[("relative_path", path)])
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::*;
    use serde_json::json;

    #[test]
    fn the_grid_fits_the_width() {
        assert_eq!(columns(361.), 2);
        assert_eq!(columns(100.), 1);
        assert_eq!(columns(0.), 1);
        let listing = MediaListing {
            items: vec![],
            truncated: true,
        };
        assert_eq!(count_label(&listing), "0+");
        assert_eq!(
            truncation_notice(),
            "Showing the 2000 most recent items. More exist on disk."
        );
    }

    #[tokio::test(start_paused = true)]
    async fn media_lists_a_runs_worktree() {
        let desk = desk(
            |_, path, query, _| match path {
                "/rpc/tasks/s/runs" => reply(200, runs("r", Some("/w"))),
                "/rpc/task-runs/r/media" => {
                    assert_eq!(query["limit"], "2000");
                    reply(
                        200,
                        json!({"items": [
                            {"relativePath": "out/a.png", "kind": "image", "size": 3, "modifiedAt": "2026-12-01T00:00:00Z"},
                            {"relativePath": "out/b.mp4", "kind": "video", "size": null, "modifiedAt": null}
                        ], "truncated": false}),
                    )
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let gallery = GalleryService::new(PanelCalls::new(client(&desk)));
        let listing = gallery
            .media(&CheckoutScope::Run("s".into()), LIMIT)
            .await
            .unwrap();
        assert_eq!(listing.items[0].name(), "a.png");
        assert_eq!(listing.items[1].kind, MediaKind::Video);
        gallery.client().link().stop();
    }
}
