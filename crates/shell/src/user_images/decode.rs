//! All user-content decoding happens on the background executor, one job at a time.
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context as _};
use image::AnimationDecoder as _;

use super::policy::{fit_size, pixel_bytes, Region, BUDGET};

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

/// Maps an SVG document of `document` size onto device pixels of a variant
/// whose full size, after `turns` quarter turns clockwise, is `size`, with the
/// variant's `region` at the pixmap's origin.
fn vector_transform(
    document: usvg::Size,
    size: (u32, u32),
    turns: u8,
    region: Option<Region>,
) -> tiny_skia::Transform {
    let (width, height) = if turns % 2 == 1 {
        (size.1 as f32, size.0 as f32)
    } else {
        (size.0 as f32, size.1 as f32)
    };
    let (x, y) = (width / document.width(), height / document.height());
    let (left, top) = region.map_or((0.0, 0.0), |region| (region.x as f32, region.y as f32));
    match turns % 4 {
        1 => tiny_skia::Transform::from_row(0.0, x, -y, 0.0, height - left, -top),
        2 => tiny_skia::Transform::from_row(-x, 0.0, 0.0, -y, width - left, height - top),
        3 => tiny_skia::Transform::from_row(0.0, -x, y, 0.0, -left, width - top),
        _ => tiny_skia::Transform::from_row(x, 0.0, 0.0, y, -left, -top),
    }
}

/// Decodes `bytes` at `size`, or of a vector only its `region`, unless
/// `cancelled` is set by the time this job holds the decoder: a job
/// superseded while it waited does no work.
pub fn decode(
    bytes: &[u8],
    size: (u32, u32),
    turns: u8,
    region: Option<Region>,
    cancelled: &AtomicBool,
) -> anyhow::Result<Arc<gpui::RenderImage>> {
    static DECODER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = DECODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cancelled.load(Ordering::Acquire) {
        bail!("decode superseded before it started");
    }
    let raster = region.map_or(size, Region::size);
    anyhow::ensure!(
        pixel_bytes(raster, 1) <= BUDGET,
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
        let mut pixmap = tiny_skia::Pixmap::new(raster.0, raster.1).context("invalid SVG size")?;
        resvg::render(
            &tree,
            vector_transform(tree.size(), size, turns, region),
            &mut pixmap.as_mut(),
        );
        // tiny-skia is premultiplied RGBA; GPUI wants straight BGRA.
        let mut bgra = image::RgbaImage::from_raw(raster.0, raster.1, pixmap.take())
            .context("invalid SVG pixels")?;
        for pixel in bgra.as_chunks_mut::<4>().0 {
            if pixel[3] > 0 {
                for channel in 0..3 {
                    pixel[channel] =
                        (u32::from(pixel[channel]) * 255 / u32::from(pixel[3])).min(255) as u8;
                }
            }
            pixel.swap(0, 2);
        }
        frames.push(image::Frame::new(bgra));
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

/// The variant of `meta` a box of `display` size paints: its full size in
/// device pixels and, for a vector too large to rasterize whole, the part of
/// it around `visible` (see [`super::policy::vector_variant`]).
pub fn target(
    meta: Metadata,
    display: (f32, f32),
    scale: f32,
    cover: bool,
    turns: u8,
    visible: (f32, f32, f32, f32),
    current: Option<((u32, u32), Region)>,
) -> ((u32, u32), Option<Region>) {
    let dimensions = if turns % 2 == 1 {
        (meta.dimensions.1, meta.dimensions.0)
    } else {
        meta.dimensions
    };
    match (meta.vector, cover) {
        (true, false) => {
            super::policy::vector_variant(dimensions, display, scale, visible, current)
        }
        (true, true) => (fit_size(dimensions, display, scale, cover, true), None),
        (false, _) => (
            super::policy::decode_size(dimensions, display, scale, cover),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_superseded_job_does_no_work() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        let error = decode(svg, (10, 10), 0, None, &AtomicBool::new(true)).unwrap_err();
        assert!(error.to_string().contains("superseded"));
    }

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
            let image = decode(&bytes, size, turns, None, &AtomicBool::new(false)).unwrap();
            assert_eq!(image.frame_count(), 2);
            assert_eq!(image.delay(0), image::Delay::from_numer_denom_ms(120, 1));
            assert_eq!(
                (image.size(0).width.0 as u32, image.size(0).height.0 as u32),
                size
            );
        }
    }

    #[test]
    fn embedded_svg_rasterizes_without_running_scripts() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <rect id="box" width="10" height="10" fill="red"/>
            <script>document.getElementById('box').setAttribute('fill', 'blue')</script>
        </svg>"#;
        let live = AtomicBool::new(false);
        for size in [(10, 10), (4, 4)] {
            let image = decode(svg, size, 0, None, &live).unwrap();
            // GPUI pixels are BGRA.
            assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
        }
    }

    #[test]
    fn png_downsampling_and_svg_rotation_keep_color_and_alpha() {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 128]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let image = decode(
            encoded.get_ref(),
            (40, 20),
            0,
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(image.as_bytes(0).unwrap().len(), 40 * 20 * 4);
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 128]);
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="5 10 20 10"><rect x="5" y="10" width="20" height="10" fill="red" fill-opacity="0.5"/></svg>"#;
        let image = decode(svg, (20, 40), 1, None, &AtomicBool::new(false)).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (20, 40));
        let pixel = &image.as_bytes(0).unwrap()[..4];
        assert_eq!(&pixel[..3], &[0, 0, 255]);
        assert!((127..=128).contains(&pixel[3]));
    }

    #[test]
    fn a_vector_region_is_the_matching_crop_of_the_whole_variant_in_every_turn() {
        // Four colored quadrants on a wide document, so a wrong turn or offset
        // shows.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="5 10 40 20"><rect x="5" y="10" width="20" height="10" fill="red"/><rect x="25" y="10" width="20" height="10" fill="lime"/><rect x="5" y="20" width="20" height="10" fill="blue"/><rect x="25" y="20" width="20" height="10" fill="yellow"/><circle cx="20" cy="18" r="7" fill="black" fill-opacity="0.5"/></svg>"#;
        let live = AtomicBool::new(false);
        for turns in 0..4 {
            let size = if turns % 2 == 0 { (80, 40) } else { (40, 80) };
            let whole = decode(svg, size, turns, None, &live).unwrap();
            // Clockwise quarter turns carry the red top-left corner around.
            let (right, bottom) = (size.0 - 1, size.1 - 1);
            let red = [(0, 0), (right, 0), (right, bottom), (0, bottom)][turns as usize];
            let at = ((red.1 * size.0 + red.0) * 4) as usize;
            assert_eq!(&whole.as_bytes(0).unwrap()[at..][..4], &[0, 0, 255, 255]);
            let region = Region {
                x: 13,
                y: 7,
                width: 21,
                height: 17,
            };
            let part = decode(svg, size, turns, Some(region), &live).unwrap();
            assert_eq!((part.size(0).width.0, part.size(0).height.0), (21, 17));
            let (whole, part) = (whole.as_bytes(0).unwrap(), part.as_bytes(0).unwrap());
            for y in 0..region.height {
                for x in 0..region.width {
                    let at = |x: u32, y: u32, width: u32| ((y * width + x) * 4) as usize;
                    let expected = &whole[at(region.x + x, region.y + y, size.0)..][..4];
                    let actual = &part[at(x, y, region.width)..][..4];
                    // Antialiased edges may round differently once translated.
                    assert!(
                        actual
                            .iter()
                            .zip(expected)
                            .all(|(a, e)| a.abs_diff(*e) <= 16),
                        "turns {turns} at {x},{y}: {actual:?} != {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn oversized_decode_is_rejected_before_allocating_pixels() {
        assert!(decode(b"", (u32::MAX, u32::MAX), 0, None, &AtomicBool::new(false)).is_err());
    }
}
