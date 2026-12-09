//! All user-content decoding happens on the background executor, one job at a time.
use std::io::Cursor;
use std::sync::Arc;

use anyhow::{bail, Context as _};
use image::AnimationDecoder as _;

use super::policy::{fit_size, pixel_bytes};

// Preserve full-resolution zoom for every raster within the existing 100 MP limit.
pub const BUDGET: u64 = 512 * 1024 * 1024;
const SOURCE_PIXEL_LIMIT: u64 = 100_000_000;

#[derive(Clone, Copy)]
pub struct Metadata {
    pub dimensions: (u32, u32),
    pub vector: bool,
    pub animated: bool,
}

fn svg_options() -> usvg::Options<'static> {
    static FONTS: std::sync::LazyLock<Arc<usvg::fontdb::Database>> =
        std::sync::LazyLock::new(|| {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            Arc::new(fonts)
        });
    usvg::Options {
        fontdb: FONTS.clone(),
        ..Default::default()
    }
}

pub fn metadata(bytes: &[u8]) -> anyhow::Result<Metadata> {
    if image::guess_format(bytes).is_ok() {
        let animated = match image::guess_format(bytes)? {
            image::ImageFormat::Gif => true,
            image::ImageFormat::WebP => {
                image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?.has_animation()
            }
            image::ImageFormat::Png => {
                image::codecs::png::PngDecoder::new(Cursor::new(bytes))?.is_apng()?
            }
            _ => false,
        };
        let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let dimensions = reader.into_dimensions()?;
        if u64::from(dimensions.0) * u64::from(dimensions.1) > SOURCE_PIXEL_LIMIT {
            bail!("image exceeds the 100 megapixel safe decode limit");
        }
        Ok(Metadata {
            dimensions,
            vector: false,
            animated,
        })
    } else {
        let tree = usvg::Tree::from_data(bytes, &svg_options())?;
        let size = tree.size().to_int_size();
        Ok(Metadata {
            dimensions: (size.width(), size.height()),
            vector: true,
            animated: false,
        })
    }
}

pub fn decode(bytes: &[u8], size: (u32, u32), turns: u8) -> anyhow::Result<Arc<gpui::RenderImage>> {
    static DECODER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = DECODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    anyhow::ensure!(
        pixel_bytes(size, 1) <= BUDGET,
        "image exceeds decoded budget"
    );
    let meta = metadata(bytes)?;
    let source_size = if turns % 2 == 1 {
        (size.1, size.0)
    } else {
        size
    };
    let mut frames = Vec::new();
    let mut append = |frame: image::Frame| -> anyhow::Result<()> {
        if pixel_bytes(size, frames.len() + 1) > BUDGET {
            bail!("animation exceeds the decoded image budget");
        }
        let delay = frame.delay();
        let rgba = image::imageops::resize(
            frame.buffer(),
            source_size.0,
            source_size.1,
            image::imageops::FilterType::Lanczos3,
        );
        let mut rgba = match turns % 4 {
            1 => image::imageops::rotate90(&rgba),
            2 => image::imageops::rotate180(&rgba),
            3 => image::imageops::rotate270(&rgba),
            _ => rgba,
        };
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        frames.push(image::Frame::from_parts(rgba, 0, 0, delay));
        Ok(())
    };
    if meta.vector {
        let tree = usvg::Tree::from_data(bytes, &svg_options())?;
        let mut pixmap =
            tiny_skia::Pixmap::new(source_size.0, source_size.1).context("invalid SVG size")?;
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(
                source_size.0 as f32 / tree.size().width(),
                source_size.1 as f32 / tree.size().height(),
            ),
            &mut pixmap.as_mut(),
        );
        // tiny-skia is premultiplied RGBA; GPUI wants straight BGRA.
        let mut rgba = image::RgbaImage::from_raw(source_size.0, source_size.1, pixmap.take())
            .context("invalid SVG pixels")?;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            if pixel[3] > 0 {
                for channel in 0..3 {
                    pixel[channel] =
                        (u32::from(pixel[channel]) * 255 / u32::from(pixel[3])).min(255) as u8;
                }
            }
        }
        append(image::Frame::new(rgba))?;
    } else {
        match image::guess_format(bytes)? {
            image::ImageFormat::Gif => {
                for frame in image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?.into_frames()
                {
                    append(frame?)?;
                }
            }
            image::ImageFormat::WebP => {
                let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?;
                if decoder.has_animation() {
                    for frame in decoder.into_frames() {
                        append(frame?)?;
                    }
                } else {
                    append(image::Frame::new(
                        image::DynamicImage::from_decoder(decoder)?.into_rgba8(),
                    ))?;
                }
            }
            image::ImageFormat::Png => {
                let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes))?;
                if decoder.is_apng()? {
                    for frame in decoder.apng()?.into_frames() {
                        append(frame?)?;
                    }
                } else {
                    append(image::Frame::new(
                        image::DynamicImage::from_decoder(decoder)?.into_rgba8(),
                    ))?;
                }
            }
            _ => append(image::Frame::new(
                image::load_from_memory(bytes)?.into_rgba8(),
            ))?,
        }
    }
    if frames.is_empty() {
        bail!("image has no frames");
    }
    Ok(Arc::new(gpui::RenderImage::new(frames)))
}

pub fn target(
    meta: Metadata,
    display: (f32, f32),
    scale: f32,
    cover: bool,
    turns: u8,
) -> (u32, u32) {
    let dimensions = if turns % 2 == 1 {
        (meta.dimensions.1, meta.dimensions.0)
    } else {
        meta.dimensions
    };
    if meta.vector {
        fit_size(dimensions, display, scale, cover, true)
    } else {
        super::policy::decode_size(dimensions, display, scale, cover)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_full_resolution_source_limit_fits_the_budget() {
        assert!(pixel_bytes((10_000, 10_000), 1) <= BUDGET);
    }

    #[test]
    fn animated_image_variants_keep_every_frame_and_delay_when_rotated() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("animation.gif");
        let mut encoder =
            image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        for color in [image::Rgba([255, 0, 0, 255]), image::Rgba([0, 0, 255, 255])] {
            encoder
                .encode_frame(image::Frame::from_parts(
                    image::RgbaImage::from_pixel(2, 3, color),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(120, 1),
                ))
                .unwrap();
        }
        drop(encoder);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(metadata(&bytes).unwrap().dimensions, (2, 3));
        for turns in 0..4 {
            let size = if turns % 2 == 0 { (2, 3) } else { (3, 2) };
            let image = decode(&bytes, size, turns).unwrap();
            assert_eq!(image.frame_count(), 2);
            assert_eq!(image.delay(0), image::Delay::from_numer_denom_ms(120, 1));
            assert_eq!(
                (image.size(0).width.0 as u32, image.size(0).height.0 as u32),
                size
            );
        }
    }

    #[test]
    fn png_downsampling_and_svg_rotation_keep_color_and_alpha() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 128]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let image = decode(encoded.get_ref(), (40, 20), 0).unwrap();
        assert_eq!(image.as_bytes(0).unwrap().len(), 40 * 20 * 4);
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 128]);
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="5 10 20 10"><rect x="5" y="10" width="20" height="10" fill="red" fill-opacity="0.5"/></svg>"#;
        let image = decode(svg, (20, 40), 1).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (20, 40));
        let pixel = &image.as_bytes(0).unwrap()[..4];
        assert_eq!(&pixel[..3], &[0, 0, 255]);
        assert!((127..=128).contains(&pixel[3]));
    }

    #[test]
    fn oversized_decode_is_rejected_before_allocating_pixels() {
        assert!(decode(b"", (u32::MAX, u32::MAX), 0).is_err());
    }
}
