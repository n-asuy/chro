//! Images sent ahead of the message that shows them to the agent.

use axum::{extract::State, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use runtime::Runtime;
use server_contract::operator::api::{ImageUpload, ImageView, MAX_IMAGE_BYTES};
use uuid::Uuid;

use super::{V1Error, V1Result, V1};
use crate::AppState;

/// Base64 inflates by a third; leave room for the JSON around it.
pub(crate) const BODY_LIMIT: usize = MAX_IMAGE_BYTES / 3 * 4 + 64 * 1024;

pub(crate) async fn upload(
    State(state): State<AppState>,
    Json(body): Json<ImageUpload>,
) -> V1Result<ImageView> {
    let name = body.name.trim();
    if name.is_empty() {
        return Err(V1Error::invalid("the image needs a file name"));
    }
    let data = STANDARD
        .decode(body.data.as_bytes())
        .map_err(|_| V1Error::invalid("the image data is not standard base64"))?;
    let image = state.runtime().image().store_image(&data, name).await?;
    Ok(V1(ImageView {
        id: image.id,
        name: image.original_name,
        size_bytes: u64::try_from(image.size_bytes).unwrap_or_default(),
    }))
}

/// The Markdown lines that show `ids` to the agent, in the order given.
pub(crate) async fn lines(state: &AppState, ids: &[Uuid]) -> Result<Option<String>, V1Error> {
    let service = state.runtime().image();
    let mut images = Vec::with_capacity(ids.len());
    for id in ids {
        let image = service.get_image(*id).await.map_err(|err| match err {
            chro_image::ImageError::NotFound => {
                V1Error::not_found(format!("image {id}; upload it first"))
            }
            other => V1Error::from(crate::ApiError::from(other)),
        })?;
        images.push((image.original_name.clone(), service.markdown_path(&image)));
    }
    Ok(server_contract::image_lines(
        images
            .iter()
            .map(|(name, path)| (name.as_str(), path.as_str())),
    ))
}

/// `prompt` with the image lines above it, as the app's composer sends it.
pub(crate) fn with_images(images: Option<String>, prompt: String) -> String {
    match images {
        Some(images) => format!("{images}\n{prompt}"),
        None => prompt,
    }
}

impl From<chro_image::ImageError> for V1Error {
    fn from(err: chro_image::ImageError) -> Self {
        crate::ApiError::from(err).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    pub(crate) async fn uploaded(app: &test_support::TestApp, name: &str) -> ImageView {
        let V1(image) = upload(
            State(app.state.clone()),
            Json(ImageUpload {
                name: name.into(),
                data: STANDARD.encode(PNG),
            }),
        )
        .await
        .unwrap();
        image
    }

    #[tokio::test]
    async fn an_uploaded_image_becomes_a_markdown_line_above_the_prompt() {
        let app = test_support::app().await;
        let image = uploaded(&app, "screen.png").await;
        assert_eq!(image.name, "screen.png");
        assert_eq!(image.size_bytes, PNG.len() as u64);

        let shown = lines(&app.state, &[image.id]).await.unwrap().unwrap();
        assert!(shown.starts_with("![screen.png]("), "{shown}");
        assert_eq!(
            with_images(Some(shown.clone()), "what is wrong here?".into()),
            format!("{shown}\nwhat is wrong here?")
        );
        assert_eq!(lines(&app.state, &[]).await.unwrap(), None);
    }

    #[tokio::test]
    async fn bad_uploads_and_unknown_ids_are_refused() {
        let app = test_support::app().await;
        let call = |name: &str, data: &str| {
            upload(
                State(app.state.clone()),
                Json(ImageUpload {
                    name: name.into(),
                    data: data.into(),
                }),
            )
        };
        for (name, data) in [(" ", STANDARD.encode(PNG)), ("a.png", "%%%".into())] {
            let err = call(name, &data).await.err().unwrap();
            assert_eq!(
                err.0.code,
                server_contract::operator::ErrorCode::InvalidRequest
            );
        }
        let missing = lines(&app.state, &[Uuid::new_v4()]).await.unwrap_err();
        assert_eq!(
            missing.0.code,
            server_contract::operator::ErrorCode::NotFound
        );
    }
}
