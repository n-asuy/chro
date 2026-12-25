//! The media of a project or a run (gallery/gallery-panel.tsx).
use super::checkout::{CheckoutScope, PanelCalls};
use super::Client;
use crate::api::ApiError;
use mobile_link::routes;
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
/// The grid: three square tiles across, 2pt apart (the photo library's grid).
pub const COLUMNS: usize = 3;
pub const GAP: f32 = 2.;

pub fn truncation_notice() -> String {
    format!("Showing the {LIMIT} most recent items. More exist on disk.")
}

/// What the grid shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaFilter {
    #[default]
    All,
    Images,
    Videos,
}

impl MediaFilter {
    pub fn matches(self, kind: MediaKind) -> bool {
        match self {
            Self::All => true,
            Self::Images => kind == MediaKind::Image,
            Self::Videos => kind == MediaKind::Video,
        }
    }
}

/// The line over the grid: the folder every shown item is in, if they share
/// one, and how many there are (`N+` when the listing was capped).
pub fn summary(items: &[&MediaItem], truncated: bool) -> String {
    let count = format!(
        "{}{} {}",
        items.len(),
        if truncated { "+" } else { "" },
        if items.len() == 1 && !truncated {
            "item"
        } else {
            "items"
        }
    );
    let folder = items
        .iter()
        .map(|item| {
            item.relative_path
                .rsplit_once('/')
                .map_or("", |(dir, _)| dir)
        })
        .reduce(|shared, dir| {
            let mut end = 0;
            for (a, b) in shared.split('/').zip(dir.split('/')) {
                if a != b {
                    break;
                }
                end += a.len() + 1;
            }
            &shared[..end.saturating_sub(1).min(shared.len())]
        })
        .filter(|folder| !folder.is_empty());
    match folder {
        Some(folder) => format!("{folder} · {count}"),
        None => count,
    }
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
        let request = self.calls.scoped(&routes::MEDIA, scope, &[]).await?;
        let envelope: MediaEnvelope = self
            .calls
            .json(request.query("limit", limit.to_string()))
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
        let request = self.calls.scoped(&routes::BINARY_FILE, scope, &[]).await?;
        self.calls.bytes(request.query("relative_path", path)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::*;
    use serde_json::json;

    fn item(path: &str, kind: MediaKind) -> MediaItem {
        MediaItem {
            relative_path: path.into(),
            kind,
            size: None,
            modified_at: None,
        }
    }

    #[test]
    fn the_summary_names_the_shared_folder_and_the_count() {
        let a = item("docs/brand/a.jpg", MediaKind::Image);
        let b = item("docs/brand/b.mp4", MediaKind::Video);
        let c = item("docs/other/c.png", MediaKind::Image);
        let top = item("cover.png", MediaKind::Image);
        assert_eq!(summary(&[&a, &b], false), "docs/brand · 2 items");
        assert_eq!(summary(&[&a, &c], false), "docs · 2 items");
        assert_eq!(summary(&[&a], false), "docs/brand · 1 item");
        assert_eq!(summary(&[&a, &top], true), "2+ items");
        assert_eq!(summary(&[], false), "0 items");
        assert_eq!(
            truncation_notice(),
            "Showing the 2000 most recent items. More exist on disk."
        );
    }

    #[test]
    fn the_filter_keeps_its_kind() {
        assert!(MediaFilter::All.matches(MediaKind::Video));
        assert!(MediaFilter::Images.matches(MediaKind::Image));
        assert!(!MediaFilter::Images.matches(MediaKind::Video));
        assert!(MediaFilter::Videos.matches(MediaKind::Video));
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
