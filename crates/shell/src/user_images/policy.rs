//! Pure sizing and admission policy, independent of GPUI and the decoder.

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
    let finite = |n: f32| {
        if n.is_finite() && n > 0.0 {
            f64::from(n)
        } else {
            1.0
        }
    };
    let (w, h) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let x = finite(display.0) * finite(scale) / w;
    let y = finite(display.1) * finite(scale) / h;
    let ratio = if cover { x.max(y) } else { x.min(y) };
    let ratio = if vector { ratio } else { ratio.min(1.0) };
    (
        (w * ratio).ceil().clamp(1.0, f64::from(u32::MAX)) as u32,
        (h * ratio).ceil().clamp(1.0, f64::from(u32::MAX)) as u32,
    )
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
