//! Canonical source rows projected into virtual-list items. Adjacent visible
//! rows share one range; hidden source rows never receive a list item.
use std::ops::Range;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SourceRows {
    runs: Vec<RowRun>,
    len: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct RowRun {
    source: Range<usize>,
    first_item: usize,
}

impl SourceRows {
    pub(super) fn contiguous(source: Range<usize>) -> Self {
        if source.is_empty() {
            return Self::default();
        }
        let len = source.len();
        Self {
            runs: vec![RowRun {
                source,
                first_item: 0,
            }],
            len,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn get(&self, item: usize) -> Option<usize> {
        if item >= self.len {
            return None;
        }
        let at = self.runs.partition_point(|run| run.first_item <= item) - 1;
        let run = &self.runs[at];
        Some(run.source.start + (item - run.first_item))
    }

    /// Keep the insertion-point behavior of a sorted row slice. A hidden
    /// caret or scroll anchor resolves to the following visible list item.
    pub(super) fn binary_search(&self, source: &usize) -> Result<usize, usize> {
        let at = self.runs.partition_point(|run| run.source.end <= *source);
        let Some(run) = self.runs.get(at) else {
            return Err(self.len);
        };
        if *source < run.source.start {
            Err(run.first_item)
        } else {
            Ok(run.first_item + (*source - run.source.start))
        }
    }
}

impl FromIterator<usize> for SourceRows {
    fn from_iter<T: IntoIterator<Item = usize>>(iter: T) -> Self {
        let mut rows = Self::default();
        for source in iter {
            let end = source.checked_add(1).expect("physical source row count");
            debug_assert!(rows.runs.last().is_none_or(|run| run.source.end <= source));
            match rows.runs.last_mut() {
                Some(run) if run.source.end == source => run.source.end = end,
                _ => rows.runs.push(RowRun {
                    source: source..end,
                    first_item: rows.len,
                }),
            }
            rows.len += 1;
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_matches_dense(dense: &[usize]) {
        let rows: SourceRows = dense.iter().copied().collect();
        assert_eq!(rows.len(), dense.len());
        for item in 0..=dense.len() {
            assert_eq!(rows.get(item), dense.get(item).copied());
        }
        assert_eq!(rows.get(usize::MAX), None);
        for source in 0..=dense.last().copied().unwrap_or(0) + 2 {
            assert_eq!(rows.binary_search(&source), dense.binary_search(&source));
        }
        assert_eq!(rows.binary_search(&usize::MAX), Err(dense.len()));
    }

    #[test]
    fn hidden_rows_preserve_list_lookup_and_scroll_insertion_points() {
        // Every combination of hidden rows covers a leading body offset,
        // adjacent hidden widgets, fold gaps, and an entirely hidden body.
        for mask in 0..1usize << 10 {
            let dense: Vec<_> = (0..10).filter(|row| mask & (1 << *row) != 0).collect();
            assert_matches_dense(&dense);
        }
    }

    #[test]
    fn unfiltered_documents_use_constant_projection_storage() {
        for count in [1, 1_000, 10_000, 100_000] {
            let rows: SourceRows = (7..7 + count).collect();
            assert_eq!(rows, SourceRows::contiguous(7..7 + count));
            assert_eq!(rows.len(), count);
            assert_eq!(rows.runs.len(), 1);
            assert!(rows.runs.capacity() <= 4);
            assert_eq!(rows.get(0), Some(7));
            assert_eq!(rows.get(count - 1), Some(7 + count - 1));
            assert_eq!(rows.binary_search(&6), Err(0));
            assert_eq!(rows.binary_search(&(7 + count)), Err(count));
        }
    }

    #[test]
    fn sparse_high_source_rows_do_not_overflow_item_conversion() {
        let rows: SourceRows = [1, 2, usize::MAX - 2, usize::MAX - 1].into_iter().collect();
        assert_eq!(rows.get(2), Some(usize::MAX - 2));
        assert_eq!(rows.get(3), Some(usize::MAX - 1));
        assert_eq!(rows.binary_search(&(usize::MAX - 3)), Err(2));
        assert_eq!(rows.binary_search(&(usize::MAX - 2)), Ok(2));
        assert_eq!(rows.binary_search(&(usize::MAX - 1)), Ok(3));
        assert_eq!(rows.binary_search(&usize::MAX), Err(4));
    }

    #[test]
    fn replacing_projection_keeps_canonical_rows_after_hidden_ranges_change() {
        assert_eq!(SourceRows::contiguous(7..7), SourceRows::default());
        for dense in [
            vec![3, 4, 5, 9, 10],
            vec![3, 9, 10],
            vec![3, 4, 5, 6, 7, 8, 9, 10],
        ] {
            assert_matches_dense(&dense);
        }
        let before: SourceRows = [3, 4, 9].into_iter().collect();
        assert_eq!(before, [3, 4, 9].into_iter().collect());
        assert_ne!(before, [3, 5, 9].into_iter().collect());
    }
}
