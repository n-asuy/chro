//! The line that joins the focused session's relation group in the left panel.
//!
//! The list is virtualized, so no surface spans the whole group and rows far
//! from the viewport are not mounted. Each row therefore draws only its own
//! slice of the line, and the slices meet at the row boundaries.

/// A row's slice of the line. The spine runs through every row between the
/// group's first and last member, related or not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConnectorRow {
    /// Where the row's branch ends; `None` for a row the spine only crosses.
    pub branch_x: Option<f32>,
    /// The spine continues through the row's top edge.
    pub above: bool,
    /// The spine continues through the row's bottom edge.
    pub below: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConnectorOp {
    Move(f32, f32),
    Line(f32, f32),
    Curve { control: (f32, f32), to: (f32, f32) },
}

/// Each list row's slice of the line, given where each related row's branch
/// ends. Fewer than two related rows draw nothing: there is nothing to connect.
pub fn connector_rows(branches: &[Option<f32>]) -> Vec<Option<ConnectorRow>> {
    let first = branches.iter().position(Option::is_some);
    let last = branches.iter().rposition(Option::is_some);
    let (Some(first), Some(last)) = (first, last) else {
        return vec![None; branches.len()];
    };
    if first == last {
        return vec![None; branches.len()];
    }
    branches
        .iter()
        .enumerate()
        .map(|(index, branch_x)| {
            (first..=last).contains(&index).then_some(ConnectorRow {
                branch_x: *branch_x,
                above: index > first,
                below: index < last,
            })
        })
        .collect()
}

/// A row's slice as a path in the row's own coordinates: the spine bends into
/// the group's first and last rows and branches straight into the rows between,
/// the way a tree view draws its guides.
pub fn connector_path(
    row: ConnectorRow,
    height: f32,
    marker_y: f32,
    spine_x: f32,
    radius: f32,
) -> Vec<ConnectorOp> {
    use ConnectorOp::{Curve, Line, Move};

    let Some(branch_x) = row.branch_x else {
        return vec![Move(spine_x, 0.0), Line(spine_x, height)];
    };
    let room = branch_x - spine_x;
    match (row.above, row.below) {
        (false, _) => {
            let radius = radius.min(room).min(height - marker_y);
            vec![
                Move(branch_x, marker_y),
                Line(spine_x + radius, marker_y),
                Curve {
                    control: (spine_x, marker_y),
                    to: (spine_x, marker_y + radius),
                },
                Line(spine_x, height),
            ]
        }
        (true, false) => {
            let radius = radius.min(room).min(marker_y);
            vec![
                Move(spine_x, 0.0),
                Line(spine_x, marker_y - radius),
                Curve {
                    control: (spine_x, marker_y),
                    to: (spine_x + radius, marker_y),
                },
                Line(branch_x, marker_y),
            ]
        }
        (true, true) => vec![
            Move(spine_x, 0.0),
            Line(spine_x, height),
            Move(spine_x, marker_y),
            Line(branch_x, marker_y),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConnectorOp::{Curve, Line, Move};

    const SPINE_X: f32 = 4.0;
    const RADIUS: f32 = 6.0;

    fn row(branch_x: Option<f32>, above: bool, below: bool) -> Option<ConnectorRow> {
        Some(ConnectorRow {
            branch_x,
            above,
            below,
        })
    }

    #[test]
    fn spans_from_the_first_to_the_last_related_row() {
        assert_eq!(
            connector_rows(&[None, Some(20.0), None, Some(30.0), Some(20.0), None]),
            [
                None,
                row(Some(20.0), false, true),
                row(None, true, true),
                row(Some(30.0), true, true),
                row(Some(20.0), true, false),
                None,
            ]
        );
    }

    #[test]
    fn draws_nothing_for_fewer_than_two_rows_there_is_nothing_to_connect() {
        assert_eq!(connector_rows(&[]), []);
        assert_eq!(
            connector_rows(&[None, Some(20.0), None]),
            [None, None, None]
        );
    }

    #[test]
    fn bends_the_spine_into_the_first_and_last_rows() {
        let first = row(Some(20.0), false, true).unwrap();
        assert_eq!(
            connector_path(first, 40.0, 20.0, SPINE_X, RADIUS),
            [
                Move(20.0, 20.0),
                Line(10.0, 20.0),
                Curve {
                    control: (4.0, 20.0),
                    to: (4.0, 26.0),
                },
                Line(4.0, 40.0),
            ]
        );
        let last = row(Some(30.0), true, false).unwrap();
        assert_eq!(
            connector_path(last, 40.0, 20.0, SPINE_X, RADIUS),
            [
                Move(4.0, 0.0),
                Line(4.0, 14.0),
                Curve {
                    control: (4.0, 20.0),
                    to: (10.0, 20.0),
                },
                Line(30.0, 20.0),
            ]
        );
    }

    #[test]
    fn branches_straight_into_a_row_in_the_middle() {
        let middle = row(Some(20.0), true, true).unwrap();
        assert_eq!(
            connector_path(middle, 40.0, 20.0, SPINE_X, RADIUS),
            [
                Move(4.0, 0.0),
                Line(4.0, 40.0),
                Move(4.0, 20.0),
                Line(20.0, 20.0),
            ]
        );
    }

    #[test]
    fn only_crosses_a_row_outside_the_group() {
        let crossed = row(None, true, true).unwrap();
        assert_eq!(
            connector_path(crossed, 40.0, 20.0, SPINE_X, RADIUS),
            [Move(4.0, 0.0), Line(4.0, 40.0)]
        );
    }

    #[test]
    fn shrinks_the_bend_to_fit_a_short_row_or_a_close_marker() {
        let first = row(Some(20.0), false, true).unwrap();
        assert_eq!(
            connector_path(first, 8.0, 4.0, SPINE_X, RADIUS),
            [
                Move(20.0, 4.0),
                Line(8.0, 4.0),
                Curve {
                    control: (4.0, 4.0),
                    to: (4.0, 8.0),
                },
                Line(4.0, 8.0),
            ]
        );
        let close = row(Some(7.0), false, true).unwrap();
        assert_eq!(
            connector_path(close, 40.0, 20.0, SPINE_X, RADIUS),
            [
                Move(7.0, 20.0),
                Line(7.0, 20.0),
                Curve {
                    control: (4.0, 20.0),
                    to: (4.0, 23.0),
                },
                Line(4.0, 40.0),
            ]
        );
    }
}
