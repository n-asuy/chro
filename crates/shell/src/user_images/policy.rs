//! Pure sizing and admission policy, independent of GPUI and the decoder.

/// Decoded pixels held across every view. Preserves full-resolution zoom for
/// every raster within the 100 MP source limit.
pub const BUDGET: u64 = 512 * 1024 * 1024;
/// The largest texture edge the GPU atlas accepts.
pub const MAX_EDGE: u32 = 16_384;

/// Vector variants up to this many pixels rasterize whole. A larger one, a
/// zoomed SVG, rasterizes only the part of it around the visible box.
pub const WHOLE_VECTOR_PIXELS: u64 = 16 * 1024 * 1024;
/// A partial vector variant reaches this fraction of the visible size past
/// each visible edge, so a short scroll paints from the variant already held.
const REGION_MARGIN: f64 = 0.25;
/// Partial variant edges snap outward to this grid of device pixels.
const REGION_GRID: u32 = 256;

/// A rectangle of device pixels within a variant's full size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    pub fn size(self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn contains(self, other: Region) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.x + self.width >= other.x + other.width
            && self.y + self.height >= other.y + other.height
    }
}

fn finite(n: f32) -> f64 {
    if n.is_finite() && n > 0.0 {
        f64::from(n)
    } else {
        1.0
    }
}

/// A vector variant contained in the displayed box: its full size in device
/// pixels, and the part of it to rasterize (`None`: all of it). `visible` is
/// the box's visible part, `(x, y, width, height)` from the box's origin in
/// display units. `current` is the part the box holds now, with its full
/// size; at the same full size it stays while it covers the visible part.
pub fn vector_variant(
    source: (u32, u32),
    display: (f32, f32),
    scale: f32,
    visible: (f32, f32, f32, f32),
    current: Option<((u32, u32), Region)>,
) -> ((u32, u32), Option<Region>) {
    let (w, h) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let ratio = (finite(display.0) * finite(scale) / w).min(finite(display.1) * finite(scale) / h);
    let edge = |n: f64| (n * ratio).ceil().clamp(1.0, f64::from(u32::MAX)) as u32;
    let full = (edge(w), edge(h));
    if full.0.max(full.1) <= MAX_EDGE
        && u64::from(full.0) * u64::from(full.1) <= WHOLE_VECTOR_PIXELS
    {
        return (full, None);
    }
    let (per_x, per_y) = (
        f64::from(full.0) / finite(display.0),
        f64::from(full.1) / finite(display.1),
    );
    let span = |start: f32, length: f32, per: f64, limit: u32| {
        let limit = f64::from(limit);
        let from = f64::from(start.max(0.0)) * per;
        let to = from + f64::from(length.max(0.0)) * per;
        let from = from.floor().min(limit);
        (from, to.ceil().min(limit).max(from))
    };
    let (left, right) = span(visible.0, visible.2, per_x, full.0);
    let (top, bottom) = span(visible.1, visible.3, per_y, full.1);
    let shown = Region {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    };
    if let Some((_, current)) =
        current.filter(|(size, current)| *size == full && current.contains(shown))
    {
        return (full, Some(current));
    }
    let grow = |start: f64, end: f64, limit: u32| {
        let margin = (end - start) * REGION_MARGIN;
        let grid = f64::from(REGION_GRID);
        let start = ((start - margin).max(0.0) / grid).floor() * grid;
        let end = (((end + margin) / grid).ceil() * grid)
            .min(f64::from(limit))
            .min(start + f64::from(MAX_EDGE));
        (start as u32, (end - start).max(1.0) as u32)
    };
    let (x, width) = grow(left, right, full.0);
    let (y, height) = grow(top, bottom, full.1);
    (
        full,
        Some(Region {
            x,
            y,
            width,
            height,
        }),
    )
}

/// Where the pixels of `region` of a `full`-size variant land in a box at
/// `origin` of `size`, in display units.
pub fn region_bounds(
    full: (u32, u32),
    region: Region,
    origin: (f32, f32),
    size: (f32, f32),
) -> ((f32, f32), (f32, f32)) {
    let x = size.0 / full.0.max(1) as f32;
    let y = size.1 / full.1.max(1) as f32;
    (
        (
            origin.0 + region.x as f32 * x,
            origin.1 + region.y as f32 * y,
        ),
        (region.width as f32 * x, region.height as f32 * y),
    )
}

/// Fit physical pixels to the displayed box. Cover takes the larger ratio.
pub fn decode_size(source: (u32, u32), display: (f32, f32), scale: f32, cover: bool) -> (u32, u32) {
    fit_size(source, display, scale, cover, false)
}

pub fn fit_size(
    source: (u32, u32),
    display: (f32, f32),
    scale: f32,
    cover: bool,
    vector: bool,
) -> (u32, u32) {
    let (w, h) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let x = finite(display.0) * finite(scale) / w;
    let y = finite(display.1) * finite(scale) / h;
    let ratio = if cover { x.max(y) } else { x.min(y) };
    let ratio = if vector { ratio } else { ratio.min(1.0) };
    let scaled = |ratio: f64, round: fn(f64) -> f64| {
        let edge = |n: f64| round(n * ratio).clamp(1.0, f64::from(u32::MAX)) as u32;
        (edge(w), edge(h))
    };
    let wanted = scaled(ratio, f64::ceil);
    if wanted.0.max(wanted.1) <= MAX_EDGE && pixel_bytes(wanted, 1) <= BUDGET {
        return wanted;
    }
    // A variant must fit one atlas texture and the decoded budget. Beyond
    // that, the GPU scales the largest one that fits.
    let limit = (f64::from(MAX_EDGE) / w.max(h)).min(((BUDGET / 4) as f64 / (w * h)).sqrt());
    scaled(limit, f64::floor)
}

pub fn pixel_bytes(size: (u32, u32), frames: usize) -> u64 {
    u64::from(size.0)
        .saturating_mul(u64::from(size.1))
        .saturating_mul(4)
        .saturating_mul(frames as u64)
}

/// Change a view's size variant, returning the variant whose last view left.
pub fn change_reference<K: Copy + Eq + std::hash::Hash>(
    references: &mut std::collections::HashMap<K, usize>,
    old: Option<K>,
    new: Option<K>,
) -> Option<K> {
    if old == new {
        return None;
    }
    if let Some(new) = new {
        *references.entry(new).or_default() += 1;
    }
    let old = old?;
    let count = references.get_mut(&old)?;
    *count -= 1;
    if *count == 0 {
        references.remove(&old);
        Some(old)
    } else {
        None
    }
}

/// Entries are (key, bytes, last use). Pending work occupies its reservation.
/// No mutation occurs unless the entire admission can succeed.
pub fn eviction_plan<K: Copy>(
    entries: &[(K, u64, u64)],
    incoming: u64,
    budget: u64,
) -> Option<Vec<K>> {
    if incoming > budget {
        return None;
    }
    let mut used = entries
        .iter()
        .fold(0u64, |sum, (_, bytes, _)| sum.saturating_add(*bytes));
    let mut entries = entries.to_vec();
    entries.sort_by_key(|(_, _, age)| *age);
    let mut evicted = Vec::new();
    for (key, bytes, _) in entries {
        if used <= budget - incoming {
            break;
        }
        used = used.saturating_sub(bytes);
        evicted.push(key);
    }
    Some(evicted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE_BOX: (f32, f32, f32, f32) = (0.0, 0.0, 600.0, 700.0);

    #[test]
    fn a_vector_at_a_reading_size_rasterizes_whole() {
        assert_eq!(
            vector_variant((1200, 1400), (600.0, 700.0), 2.0, WHOLE_BOX, None),
            ((1200, 1400), None)
        );
    }

    #[test]
    fn a_zoomed_vector_rasterizes_the_visible_part_with_a_margin_on_the_grid() {
        // 10x: 12000x14000 device pixels, of which 2000x2200 are visible.
        let (full, region) = vector_variant(
            (1200, 1400),
            (6000.0, 7000.0),
            2.0,
            (2000.0, 3000.0, 1000.0, 1100.0),
            None,
        );
        assert_eq!(full, (12000, 14000));
        assert_eq!(
            region,
            Some(Region {
                x: 3328,
                y: 5376,
                width: 3328,
                height: 3584,
            })
        );
    }

    #[test]
    fn a_short_scroll_keeps_the_part_already_rasterized() {
        let zoomed = |x: f32, current: Option<Region>| {
            let current = current.map(|region| ((12000, 14000), region));
            vector_variant(
                (1200, 1400),
                (6000.0, 7000.0),
                2.0,
                (x, 3000.0, 1000.0, 1100.0),
                current,
            )
            .1
        };
        let first = zoomed(2000.0, None);
        assert_eq!(zoomed(2100.0, first), first);
        // Past its edge, a new part around the visible one.
        let moved = zoomed(3000.0, first).unwrap();
        assert_ne!(Some(moved), first);
        assert!(moved.x <= 6000 && moved.x + moved.width >= 8000);
        // Another zoom level never reuses a part of the old one, even where
        // the old part's pixels would cover the visible ones.
        let other = vector_variant(
            (1200, 1400),
            (6600.0, 7700.0),
            2.0,
            (1700.0, 3000.0, 1000.0, 1100.0),
            first.map(|region| ((12000, 14000), region)),
        );
        assert_eq!(other.0, (13200, 15400));
        assert_eq!(other.1.unwrap().x, 2816);
    }

    #[test]
    fn a_part_at_the_edge_stays_inside_the_image() {
        let (full, region) = vector_variant(
            (1200, 1400),
            (6000.0, 7000.0),
            2.0,
            (5500.0, 6500.0, 1000.0, 1100.0),
            None,
        );
        let region = region.unwrap();
        assert_eq!(region.x + region.width, full.0);
        assert_eq!(region.y + region.height, full.1);
    }

    #[test]
    fn a_part_lands_where_it_belongs_in_the_box() {
        let region = Region {
            x: 3000,
            y: 4000,
            width: 1000,
            height: 2000,
        };
        assert_eq!(
            region_bounds((12000, 14000), region, (10.0, 20.0), (6000.0, 7000.0)),
            ((1510.0, 2020.0), (500.0, 1000.0))
        );
    }

    #[test]
    fn physical_pixels_follow_display_scale_and_do_not_upscale_rasters() {
        assert_eq!(
            decode_size((2048, 1536), (640.0, 480.0), 1.0, false),
            (640, 480)
        );
        assert_eq!(
            decode_size((2048, 1536), (640.0, 480.0), 2.0, false),
            (1280, 960)
        );
        assert_eq!(
            decode_size((2048, 1536), (4096.0, 3072.0), 2.0, false),
            (2048, 1536)
        );
    }

    #[test]
    fn cover_preserves_sharpness_and_svg_can_scale_up() {
        assert_eq!(decode_size((200, 100), (40.0, 40.0), 2.0, true), (160, 80));
        assert_eq!(decode_size((200, 100), (40.0, 40.0), 2.0, false), (80, 40));
        assert_eq!(
            fit_size((200, 100), (800.0, 400.0), 2.0, false, true),
            (1600, 800)
        );
    }

    #[test]
    fn a_zoomed_vector_is_rasterized_within_the_budget_and_texture_edge() {
        // A 1200x1400 SVG zoomed 8x in a ~1200px viewport on a 2x display.
        let (width, height) = fit_size((1200, 1400), (9700.0, 11316.0), 2.0, false, true);
        assert!(pixel_bytes((width, height), 1) <= BUDGET);
        assert!(width <= MAX_EDGE && height <= MAX_EDGE);
        assert!((f64::from(width) / f64::from(height) - 1200.0 / 1400.0).abs() < 0.001);
        // Far more than the budget allows: the largest variant that fits.
        assert!(pixel_bytes((width + 2, height + 2), 1) > BUDGET);
    }

    #[test]
    fn a_long_image_is_capped_at_the_texture_edge() {
        let size = decode_size((40_000, 1_000), (40_000.0, 1_000.0), 1.0, false);
        assert_eq!(size, (MAX_EDGE, 409));
    }

    #[test]
    fn invalid_sizes_never_overflow_or_allocate_zero_pixels() {
        assert_eq!(
            decode_size((0, 0), (f32::NAN, f32::INFINITY), 0.0, false),
            (1, 1)
        );
        assert_eq!(pixel_bytes((u32::MAX, u32::MAX), usize::MAX), u64::MAX);
        assert_eq!(pixel_bytes((1280, 960), 24), 117_964_800);
    }

    #[test]
    fn admission_evicts_oldest_first_and_counts_pending_reservations() {
        let entries = [(1, 40, 5), (2, 30, 1), (3, 20, 3)];
        assert_eq!(eviction_plan(&entries, 35, 100), Some(vec![2]));
        assert_eq!(eviction_plan(&entries, 70, 100), Some(vec![2, 3, 1]));
        assert_eq!(eviction_plan(&entries, 0, 100), Some(vec![]));
        assert_eq!(eviction_plan(&entries, 101, 100), None);
    }

    #[test]
    fn zoom_and_shared_views_release_only_the_final_variant_reference() {
        let mut references = std::collections::HashMap::new();
        assert_eq!(change_reference(&mut references, None, Some("fit")), None);
        assert_eq!(change_reference(&mut references, None, Some("fit")), None);
        assert_eq!(
            change_reference(&mut references, Some("fit"), Some("zoom")),
            None
        );
        assert_eq!(
            change_reference(&mut references, Some("fit"), None),
            Some("fit")
        );
        assert_eq!(
            change_reference(&mut references, Some("zoom"), Some("fit")),
            Some("zoom")
        );
        assert_eq!(
            change_reference(&mut references, Some("fit"), Some("fit")),
            None
        );
        assert_eq!(
            change_reference(&mut references, Some("fit"), None),
            Some("fit")
        );
        assert!(references.is_empty());
    }

    #[test]
    fn exact_budget_boundary_and_empty_cache() {
        assert_eq!(eviction_plan(&[(1, 64, 0)], 36, 100), Some(vec![]));
        assert_eq!(eviction_plan::<u64>(&[], 100, 100), Some(vec![]));
        assert_eq!(eviction_plan::<u64>(&[], u64::MAX, 100), None);
    }
}
