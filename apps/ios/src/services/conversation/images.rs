//! The images a conversation shows (SwiftUI app: ChroServices/ConversationReferences.swift
//! images, ConversationLiveReferences.swift; desktop: markdown.tsx `AgentImage`,
//! markdown-image-source.ts): an image an agent wrote into its reply, and an
//! image attached to a prompt.
use super::links::{Answer, Answers, ImageSource, PathLinks, PathTarget};
use super::web;
use crate::api::ApiError;
use mobile_link::client::{RawRequest, RawResponse};
use server_contract::operator::ErrorCode;
use server_contract::ImageMetadataResponse;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An image's bytes and what the reply knows of it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyImage {
    pub data: Arc<Vec<u8>>,
    /// The file, where the phone can open it.
    pub target: Option<PathTarget>,
    /// An attached image's name and format.
    pub file_name: Option<String>,
    pub format: Option<String>,
}

impl ReplyImage {
    fn bytes(data: Vec<u8>) -> Self {
        Self {
            data: Arc::new(data),
            target: None,
            file_name: None,
            format: None,
        }
    }
}

/// Where an image's bytes come from, once that is known.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Origin {
    Web(String),
    Attached(String),
    Absolute(String),
    File(PathTarget),
}

/// The bytes held at once; an image drawn again after it gave way is loaded again.
const CAPACITY: usize = 24;
const MISS_LIFETIME: Duration = Duration::from_secs(30);

/// Loads and keeps the images of one session's conversation.
#[derive(Clone)]
pub struct ReplyImages {
    links: PathLinks,
    answers: Arc<Mutex<Answers<Origin, ReplyImage>>>,
}

impl ReplyImages {
    pub fn new(links: PathLinks) -> Self {
        Self {
            links,
            answers: Arc::new(Mutex::new(Answers::new(CAPACITY, MISS_LIFETIME))),
        }
    }

    /// What is known of an image: unknown while it is being located, missing
    /// only once it is known not to exist.
    pub fn image(&self, source: &ImageSource) -> Answer<ReplyImage> {
        if let ImageSource::Inline(data) = source {
            return Answer::Found(ReplyImage::bytes(data.clone()));
        }
        match self.origin(source) {
            Answer::Found(origin) => self.answers.lock().unwrap().get(&origin),
            Answer::Missing => Answer::Missing,
            Answer::Unknown => Answer::Unknown,
        }
    }

    /// Only a relative path waits on resolution.
    fn origin(&self, source: &ImageSource) -> Answer<Origin> {
        match source {
            ImageSource::Remote(url) => Answer::Found(Origin::Web(url.clone())),
            ImageSource::Attached(path) => Answer::Found(Origin::Attached(path.clone())),
            ImageSource::Absolute(path) => Answer::Found(Origin::Absolute(path.clone())),
            ImageSource::Inline(_) | ImageSource::Unusable => Answer::Missing,
            ImageSource::Relative(path) => match self.links.resolution(path) {
                Answer::Unknown => Answer::Unknown,
                Answer::Found(target) if !target.is_directory => {
                    Answer::Found(Origin::File(target))
                }
                _ => Answer::Missing,
            },
        }
    }

    /// Locates and loads the images not known yet; resolves when their answers are in.
    pub fn resolve(
        &self,
        sources: Vec<ImageSource>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        let relative: Vec<String> = sources
            .iter()
            .filter_map(|s| match s {
                ImageSource::Relative(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        let located = self.links.resolve(relative);
        let this = self.clone();
        let loads_now = this.take_due(&sources);
        if located.is_none() && loads_now.is_empty() {
            return None;
        }
        Some(async move {
            let mut due = loads_now;
            if let Some(located) = located {
                located.await;
                due.extend(this.take_due(&sources));
            }
            this.load(due).await;
        })
    }

    fn take_due(&self, sources: &[ImageSource]) -> Vec<Origin> {
        let origins: Vec<Origin> = sources
            .iter()
            .filter_map(|s| self.origin(s).found().cloned())
            .collect();
        self.answers
            .lock()
            .unwrap()
            .take_due(origins, Instant::now())
    }

    async fn load(&self, due: Vec<Origin>) {
        if due.is_empty() {
            return;
        }
        let this = self.clone();
        let task = self.links.client().runtime().spawn(async move {
            for origin in due {
                let loaded = this.load_one(&origin).await;
                let mut answers = this.answers.lock().unwrap();
                match loaded {
                    Ok(image) => answers.settle(
                        std::slice::from_ref(&origin),
                        image
                            .map(|i| HashMap::from([(origin.clone(), i)]))
                            .unwrap_or_default(),
                        Instant::now(),
                    ),
                    Err(_) => answers.fail(std::slice::from_ref(&origin), Instant::now()),
                }
            }
        });
        task.await.ok();
    }

    async fn load_one(&self, origin: &Origin) -> Result<Option<ReplyImage>, ApiError> {
        match origin {
            Origin::Web(url) => match web::get(url).await {
                Ok((status, data)) if (200..300).contains(&status) => {
                    Ok(Some(ReplyImage::bytes(data)))
                }
                Ok(_) => Ok(None),
                Err(message) => Err(ApiError::new(ErrorCode::Unreachable, message)),
            },
            Origin::Attached(path) => prompt_image(&self.links, path).await,
            Origin::Absolute(path) => {
                // A file of a checkout the phone browses opens there; elsewhere
                // the session serves what its replies name.
                if let Some(target) = self.links.target_of_absolute(path).await? {
                    return self.file(target).await;
                }
                let Some(session) = self.links.scope().session_id.clone() else {
                    return Ok(None);
                };
                let request =
                    RawRequest::get(RawRequest::path(&["rpc", "tasks", &session, "reply-image"]))
                        .query("path", path);
                Ok(bytes(&self.links, request).await?.map(ReplyImage::bytes))
            }
            Origin::File(target) => self.file(target.clone()).await,
        }
    }

    async fn file(&self, target: PathTarget) -> Result<Option<ReplyImage>, ApiError> {
        let base = match self.links.calls().base(&target.checkout()).await {
            Ok(base) => base,
            Err(error) if error.is(ErrorCode::NotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut segments = base;
        segments.push("binary-file".into());
        let request =
            RawRequest::get(RawRequest::path(&segments)).query("relative_path", &target.path);
        Ok(bytes(&self.links, request).await?.map(|data| ReplyImage {
            data: Arc::new(data),
            target: Some(target),
            file_name: None,
            format: None,
        }))
    }

    /// Leaving the conversation lets its image bytes go.
    pub fn forget(&self) {
        self.answers.lock().unwrap().forget();
    }
}

/// An image attached to a prompt (`.chro-context/<file>`): its metadata names
/// the route that serves it (markdown-image-source.ts).
pub async fn prompt_image(links: &PathLinks, path: &str) -> Result<Option<ReplyImage>, ApiError> {
    let metadata: ImageMetadataResponse = links
        .client()
        .json(RawRequest::get("/rpc/images/metadata").query("path", path))
        .await?;
    let Some(proxy) = metadata.proxy_url.filter(|_| metadata.exists) else {
        return Ok(None);
    };
    let Some(data) = bytes(links, RawRequest::get(&proxy)).await? else {
        return Ok(None);
    };
    Ok(Some(ReplyImage {
        data: Arc::new(data),
        target: None,
        file_name: metadata.file_name,
        format: metadata.format,
    }))
}

/// The bytes of a 2xx answer; None when the host refused them, an error when
/// it could not answer.
async fn bytes(links: &PathLinks, request: RawRequest) -> Result<Option<Vec<u8>>, ApiError> {
    let response = links.client().send(request).await?;
    if response.status() >= 500 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            format!("HTTP {}", response.status()),
        ));
    }
    if !response.is_success() {
        return Ok(None);
    }
    Ok(Some(match response {
        RawResponse::Binary { data, .. } => data,
        RawResponse::Text { text, .. } => text.into_bytes(),
        RawResponse::Json { body, .. } => body.to_string().into_bytes(),
    }))
}

/// An image's own size: a bitmap's pixels (as points, as a browser lays it
/// out), an SVG's width and height or view box. None for bytes that are no
/// image this reads.
pub fn image_size(data: &[u8]) -> Option<(f32, f32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]) as f32);
    let le16 = |at: usize| Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as f32);
    let be32 = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as f32);
    let le24 = |at: usize| {
        let b = data.get(at..at + 3)?;
        Some((b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16) as f32)
    };
    let size = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        (be32(16)?, be32(20)?)
    } else if data.starts_with(b"GIF8") {
        (le16(6)?, le16(8)?)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        let mut at = 2;
        loop {
            while data.get(at) == Some(&0xFF) && data.get(at + 1) == Some(&0xFF) {
                at += 1;
            }
            if data.get(at) != Some(&0xFF) {
                return None;
            }
            let marker = *data.get(at + 1)?;
            let length = be16(at + 2)? as usize;
            let is_frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_frame {
                break (be16(at + 7)?, be16(at + 5)?);
            }
            at += 2 + length;
        }
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        match data.get(12..16)? {
            b"VP8 " => (
                (le16(26)? as u32 & 0x3FFF) as f32,
                (le16(28)? as u32 & 0x3FFF) as f32,
            ),
            b"VP8L" => {
                let bits = u32::from_le_bytes(data.get(21..25)?.try_into().ok()?);
                (
                    (bits & 0x3FFF) as f32 + 1.,
                    ((bits >> 14) & 0x3FFF) as f32 + 1.,
                )
            }
            b"VP8X" => (le24(24)? + 1., le24(27)? + 1.),
            _ => return None,
        }
    } else {
        svg_size(std::str::from_utf8(data).ok()?)?
    };
    (size.0 > 0. && size.1 > 0.).then_some(size)
}

fn svg_size(text: &str) -> Option<(f32, f32)> {
    let start = text.find("<svg")?;
    let tag = &text[start..start + text[start..].find('>')?];
    let attribute = |name: &str| {
        let at = tag.find(&format!(" {name}="))? + name.len() + 2;
        let quote = tag[at..].chars().next()?;
        let rest = &tag[at + 1..];
        Some(rest[..rest.find(quote)?].trim().to_owned())
    };
    let length = |value: Option<String>| {
        let value = value?;
        let number = value.trim_end_matches("px");
        number.parse::<f32>().ok().filter(|_| !value.ends_with('%'))
    };
    if let (Some(width), Some(height)) = (length(attribute("width")), length(attribute("height"))) {
        return Some((width, height));
    }
    let view_box: Vec<f32> = attribute("viewBox")?
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    (view_box.len() == 4).then(|| (view_box[2], view_box[3]))
}

/// The width an image is shown at: its own, never wider than the column nor
/// taller than 480 points (`max-h-[480px] max-w-full object-contain`).
pub fn fitted_size(size: (f32, f32), column: f32) -> (f32, f32) {
    let (width, height) = size;
    let scale = (column / width).min(480. / height).min(1.);
    (width * scale, height * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_sizes_read_from_their_headers() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        assert_eq!(image_size(&png), Some((640., 480.)));
        let gif = b"GIF89a\x20\x00\x10\x00".to_vec();
        assert_eq!(image_size(&gif), Some((32., 16.)));
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00,
            0x64, 0x00, 0xC8,
        ];
        assert_eq!(image_size(&jpeg), Some((200., 100.)));
        assert_eq!(
            image_size(br#"<svg xmlns="x" width="120" height="40px"></svg>"#),
            Some((120., 40.))
        );
        assert_eq!(
            image_size(br#"<?xml?><svg viewBox="0 0 24 12" width="100%"></svg>"#),
            Some((24., 12.))
        );
        assert_eq!(image_size(b"hello"), None);
    }

    #[test]
    fn a_reply_image_is_scaled_down_to_fit_never_up() {
        assert_eq!(fitted_size((100., 50.), 300.), (100., 50.));
        assert_eq!(fitted_size((600., 300.), 300.), (300., 150.));
        assert_eq!(fitted_size((200., 960.), 300.), (100., 480.));
    }
}
