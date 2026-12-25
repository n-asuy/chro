//! The lines that join a delegating session to the sessions nested under it.
//!
//! The list is virtualized, so no surface spans a whole tree and rows far from
//! the viewport are not mounted. Each row therefore draws only its own slices
//! of the lines, and the slices meet at the row boundaries.

use std::rc::Rc;

use backend_protocol::TaskId;

/// A session row as the lines see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub session: TaskId,
    /// The session that delegated this one, listed or not.
    pub delegator: Option<TaskId>,
    /// Nesting level, 0 at the top of the list.
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailShape {
    /// The delegator's own row: the rail leaves its marker.
    Start,
    /// A row deeper in the tree, which the rail only crosses.
    Through,
    /// A delegated session with more of its siblings below.
    Branch,
    /// The last delegated session: the rail bends into it.
    End,
}

/// A row's slice of one delegator's rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailSlice {
    /// The delegator's nesting level. The rail runs under its marker.
    pub depth: usize,
    pub shape: RailShape,
    pub emphasized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConnectorOp {
    Move(f32, f32),
    Line(f32, f32),
    Curve { control: (f32, f32), to: (f32, f32) },
}

/// Where a slice's parts are, in the row's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailGeometry {
    /// Down to the next row's top edge.
    pub height: f32,
    /// The marker's center.
    pub marker_y: f32,
    /// Where the rail leaves the delegator's marker.
    pub start_y: f32,
    pub rail_x: f32,
    /// Where a delegated session's branch ends, before its marker.
    pub branch_x: f32,
    pub radius: f32,
}

/// Which rows of a list the lines join. It holds one entry per list item and
/// no slices: a slice is made when its row is drawn, so neither a deep tree
/// nor a long list costs more than the rows on screen.
#[derive(Debug, Default)]
pub struct DelegationTree {
    /// `None` is an item that is no session (a heading, a fold); no tree
    /// spans it.
    items: Vec<Option<TreeItem>>,
}

#[derive(Debug)]
struct TreeItem {
    row: TreeRow,
    /// The closest row above that this one is nested deeper than.
    enclosing: Option<usize>,
    /// The enclosing row is the session that delegated this one. It is not
    /// when a list still shows a row whose own delegator has left it.
    joined: bool,
    /// The last row joined to this one, where its rail ends.
    last_child: Option<usize>,
}

impl DelegationTree {
    pub fn new(rows: impl IntoIterator<Item = Option<TreeRow>>) -> Self {
        let mut items: Vec<Option<TreeItem>> = Vec::new();
        // The rows enclosing the one being read, outermost first.
        let mut enclosing: Vec<(usize, TreeRow)> = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            let Some(row) = row else {
                enclosing.clear();
                items.push(None);
                continue;
            };
            while enclosing
                .last()
                .is_some_and(|(_, at)| at.depth >= row.depth)
            {
                enclosing.pop();
            }
            let outer = enclosing.last().copied();
            let joined = outer.is_some_and(|(_, at)| {
                at.depth + 1 == row.depth && row.delegator == Some(at.session)
            });
            if let (true, Some((parent, _))) = (joined, outer) {
                if let Some(parent) = &mut items[parent] {
                    parent.last_child = Some(index);
                }
            }
            items.push(Some(TreeItem {
                row,
                enclosing: outer.map(|(index, _)| index),
                joined,
                last_child: None,
            }));
            enclosing.push((index, row));
        }
        Self { items }
    }

    /// Brings `held` up to date with `rows`, keeping it when they are the
    /// rows it was made from.
    pub fn sync(held: &mut Rc<Self>, rows: impl Iterator<Item = Option<TreeRow>> + Clone) {
        let same = held
            .items
            .iter()
            .map(|item| item.as_ref().map(|item| item.row))
            .eq(rows.clone());
        if !same {
            *held = Rc::new(Self::new(rows));
        }
    }

    /// Whether any line may cross the item at `index`.
    pub fn spans(&self, index: usize) -> bool {
        self.item(index)
            .is_some_and(|item| item.enclosing.is_some() || item.last_child.is_some())
    }

    /// The slices the item at `index` draws, outermost first. Only the first
    /// `rails` nesting levels have room for one. The line down from
    /// `selected` to its own delegated sessions stands out.
    pub fn slices(&self, index: usize, selected: Option<TaskId>, rails: usize) -> Vec<RailSlice> {
        let Some(item) = self.item(index) else {
            return Vec::new();
        };
        let mut slices = Vec::new();
        let mut add = |owner: &TreeItem, shape| {
            if owner.row.depth < rails {
                slices.push(RailSlice {
                    depth: owner.row.depth,
                    shape,
                    emphasized: selected == Some(owner.row.session),
                });
            }
        };
        if item.last_child.is_some() {
            add(item, RailShape::Start);
        }
        let mut joined = item.joined;
        let mut outer = item.enclosing;
        while let Some(owner) = outer.and_then(|outer| self.item(outer)) {
            match owner.last_child {
                Some(last) if last > index => add(
                    owner,
                    if joined {
                        RailShape::Branch
                    } else {
                        RailShape::Through
                    },
                ),
                Some(last) if last == index => add(owner, RailShape::End),
                _ => {}
            }
            joined = false;
            outer = owner.enclosing;
        }
        slices.reverse();
        slices
    }

    fn item(&self, index: usize) -> Option<&TreeItem> {
        self.items.get(index)?.as_ref()
    }
}

/// A slice as a path, the way a tree view draws its guides.
pub fn connector_path(shape: RailShape, at: RailGeometry) -> Vec<ConnectorOp> {
    use ConnectorOp::{Curve, Line, Move};

    let RailGeometry {
        height,
        marker_y,
        start_y,
        rail_x,
        branch_x,
        radius,
    } = at;
    match shape {
        RailShape::Start => vec![Move(rail_x, start_y.min(height)), Line(rail_x, height)],
        RailShape::Through => vec![Move(rail_x, 0.0), Line(rail_x, height)],
        RailShape::Branch => vec![
            Move(rail_x, 0.0),
            Line(rail_x, height),
            Move(rail_x, marker_y),
            Line(branch_x, marker_y),
        ],
        RailShape::End => {
            let radius = radius.min(branch_x - rail_x).min(marker_y);
            vec![
                Move(rail_x, 0.0),
                Line(rail_x, marker_y - radius),
                Curve {
                    control: (rail_x, marker_y),
                    to: (rail_x + radius, marker_y),
                },
                Line(branch_x, marker_y),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConnectorOp::{Curve, Line, Move};
    use RailShape::{Branch, End, Start, Through};

    const GEOMETRY: RailGeometry = RailGeometry {
        height: 32.0,
        marker_y: 15.0,
        start_y: 26.0,
        rail_x: 23.0,
        branch_x: 37.0,
        radius: 6.0,
    };

    fn session(n: u128) -> TaskId {
        TaskId::from_uuid(uuid::Uuid::from_u128(n))
    }

    fn row(name: u128, delegator: Option<u128>, depth: usize) -> Option<TreeRow> {
        Some(TreeRow {
            session: session(name),
            delegator: delegator.map(session),
            depth,
        })
    }

    /// Rows at these levels, each delegated by the closest row above that is
    /// one level up. Sessions are named by their position.
    fn nested(depths: &[usize]) -> Vec<Option<TreeRow>> {
        depths
            .iter()
            .enumerate()
            .map(|(index, &depth)| {
                let delegator = depths[..index]
                    .iter()
                    .rposition(|&above| above + 1 == depth)
                    .map(|index| index as u128);
                row(index as u128, delegator, depth)
            })
            .collect()
    }

    /// Each item's slices as (delegator's level, shape).
    fn shapes(rows: &[Option<TreeRow>]) -> Vec<Vec<(usize, RailShape)>> {
        let tree = DelegationTree::new(rows.iter().copied());
        (0..rows.len())
            .map(|index| {
                tree.slices(index, None, usize::MAX)
                    .into_iter()
                    .map(|slice| (slice.depth, slice.shape))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn joins_a_delegator_to_the_sessions_nested_under_it_and_to_nothing_else() {
        assert_eq!(
            shapes(&nested(&[0, 0, 1, 1, 0])),
            [
                vec![],
                vec![(0, Start)],
                vec![(0, Branch)],
                vec![(0, End)],
                vec![],
            ]
        );
    }

    #[test]
    fn draws_nothing_without_a_nested_session() {
        assert!(shapes(&[]).is_empty());
        let rows = [row(1, None, 0), None, row(2, None, 0)];
        assert_eq!(shapes(&rows), [vec![], vec![], vec![]]);
        let tree = DelegationTree::new(rows);
        assert!((0..4).all(|index| !tree.spans(index)));
    }

    #[test]
    fn an_outer_rail_passes_the_grandchildren_on_its_way_to_the_next_child() {
        assert_eq!(
            shapes(&nested(&[0, 1, 2, 2, 1])),
            [
                vec![(0, Start)],
                vec![(0, Branch), (1, Start)],
                vec![(0, Through), (1, Branch)],
                vec![(0, Through), (1, End)],
                vec![(0, End)],
            ]
        );
    }

    #[test]
    fn an_outer_rail_stops_at_its_last_child_even_when_that_one_delegated_too() {
        assert_eq!(
            shapes(&nested(&[0, 1, 2])),
            [vec![(0, Start)], vec![(0, End), (1, Start)], vec![(1, End)]]
        );
    }

    /// A, B, and C which B delegated: once B has left the list, C stays one
    /// level deep right below A, which never delegated it.
    #[test]
    fn a_session_whose_delegator_left_the_list_is_not_joined_to_the_one_above() {
        let (a, b, c) = (row(1, None, 0), row(2, None, 0), row(3, Some(2), 1));
        assert_eq!(
            shapes(&[a, b, c]),
            [vec![], vec![(0, Start)], vec![(0, End)]]
        );
        assert_eq!(shapes(&[a, c]), [vec![], vec![]]);
    }

    /// The session above really delegates others: only those are joined, and
    /// its rail crosses the row it has nothing to do with.
    #[test]
    fn a_rail_passes_a_row_whose_own_delegator_left_the_list() {
        let rows = [
            row(1, None, 0),
            // Delegated by a session that was listed under 1.
            row(3, Some(2), 2),
            row(4, Some(1), 1),
        ];
        assert_eq!(
            shapes(&rows),
            [vec![(0, Start)], vec![(0, Through)], vec![(0, End)]]
        );
    }

    #[test]
    fn a_heading_ends_the_trees_above_it() {
        assert_eq!(
            shapes(&[
                row(1, None, 0),
                None,
                row(2, Some(1), 1),
                row(3, Some(2), 2)
            ]),
            [vec![], vec![], vec![(1, Start)], vec![(1, End)]]
        );
    }

    #[test]
    fn only_the_selected_sessions_own_line_stands_out() {
        let tree = DelegationTree::new(nested(&[0, 1, 2, 1]));
        let emphasized = (0..4)
            .map(|index| {
                tree.slices(index, Some(session(1)), usize::MAX)
                    .into_iter()
                    .map(|slice| (slice.depth, slice.emphasized))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            emphasized,
            [
                vec![(0, false)],
                vec![(0, false), (1, true)],
                vec![(0, false), (1, true)],
                vec![(0, false)],
            ]
        );
    }

    /// Every level's first child delegates again and has a sibling below, so
    /// the rail of every level is open at the deepest row. Slices for all of
    /// them would be quadratic; a row makes only those it has room for.
    #[test]
    fn a_deep_branching_tree_makes_only_the_slices_a_row_has_room_for() {
        const LEVELS: usize = 20_000;
        const RAILS: usize = 12;
        let down = (0..=LEVELS).map(|depth| {
            row(
                depth as u128,
                depth.checked_sub(1).map(|above| above as u128),
                depth,
            )
        });
        let siblings = (1..LEVELS)
            .rev()
            .map(|depth| row((LEVELS + depth) as u128, Some(depth as u128 - 1), depth));
        let rows = down.chain(siblings).collect::<Vec<_>>();
        let tree = DelegationTree::new(rows.iter().copied());
        assert_eq!(tree.items.len(), rows.len(), "one entry per row");

        let shapes = |index| {
            tree.slices(index, None, RAILS)
                .into_iter()
                .map(|slice| (slice.depth, slice.shape))
                .collect::<Vec<_>>()
        };
        assert_eq!(shapes(0), [(0, Start)]);
        assert_eq!(shapes(1), [(0, Branch), (1, Start)]);
        let through = (0..RAILS).map(|depth| (depth, Through)).collect::<Vec<_>>();
        assert_eq!(shapes(LEVELS), through, "the deepest row");
        assert_eq!(shapes(LEVELS + 1), through, "its delegator's sibling");
        assert_eq!(shapes(rows.len() - 2), [(0, Through), (1, End)]);
        assert_eq!(shapes(rows.len() - 1), [(0, End)]);
    }

    #[test]
    fn the_tree_is_kept_until_its_rows_change() {
        let mut rows = nested(&[0, 1, 1]);
        let mut held = Rc::default();
        DelegationTree::sync(&mut held, rows.iter().copied());
        let first = held.clone();
        DelegationTree::sync(&mut held, rows.iter().copied());
        assert!(Rc::ptr_eq(&first, &held));
        rows.pop();
        DelegationTree::sync(&mut held, rows.iter().copied());
        assert!(!Rc::ptr_eq(&first, &held));
        assert_eq!(held.slices(1, None, usize::MAX)[0].shape, End);
    }

    #[test]
    fn the_rail_leaves_the_delegators_marker_and_reaches_the_next_row() {
        assert_eq!(
            connector_path(Start, GEOMETRY),
            [Move(23.0, 26.0), Line(23.0, 32.0)]
        );
        assert_eq!(
            connector_path(Through, GEOMETRY),
            [Move(23.0, 0.0), Line(23.0, 32.0)]
        );
    }

    #[test]
    fn branches_straight_to_a_session_with_siblings_below() {
        assert_eq!(
            connector_path(Branch, GEOMETRY),
            [
                Move(23.0, 0.0),
                Line(23.0, 32.0),
                Move(23.0, 15.0),
                Line(37.0, 15.0),
            ]
        );
    }

    #[test]
    fn bends_into_the_last_session() {
        assert_eq!(
            connector_path(End, GEOMETRY),
            [
                Move(23.0, 0.0),
                Line(23.0, 9.0),
                Curve {
                    control: (23.0, 15.0),
                    to: (29.0, 15.0),
                },
                Line(37.0, 15.0),
            ]
        );
    }

    #[test]
    fn shrinks_the_bend_to_fit_a_short_row_or_a_close_marker() {
        let bend = |at| match connector_path(End, at)[2] {
            Curve { to, .. } => to.0 - at.rail_x,
            _ => unreachable!("the third step is the bend"),
        };
        assert_eq!(
            bend(RailGeometry {
                marker_y: 4.0,
                ..GEOMETRY
            }),
            4.0
        );
        assert_eq!(
            bend(RailGeometry {
                branch_x: 26.0,
                ..GEOMETRY
            }),
            3.0
        );
    }
}
