//! What a session card opened beside it: one target at a time, with a
//! back/forward history like a browser's. Each entry keeps the view chosen
//! for it; asking for the shown target again only re-aligns it (the shell
//! scrolls back to its line whenever it shows an entry).

/// Something a panel shows.
pub trait PanelTarget {
    /// The same thing to show, whatever line or scope it was asked at.
    fn same(&self, other: &Self) -> bool;
    /// A reference to a line, which opens the file itself.
    fn at_line(&self) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelEntry<T, M> {
    pub target: T,
    /// The chosen view; `None` is the target's default.
    pub mode: Option<M>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelHistory<O, T, M> {
    /// The session whose card opened it.
    owner: O,
    entries: Vec<PanelEntry<T, M>>,
    at: usize,
}

impl<O: PartialEq, T: PanelTarget, M> PanelHistory<O, T, M> {
    /// Show `target` for `owner`'s card: a new history for another session,
    /// a re-alignment for the shown target, otherwise a new step that drops
    /// whatever was ahead.
    pub fn opened(previous: Option<Self>, owner: O, target: T) -> Self {
        let Some(mut panel) = previous.filter(|panel| panel.owner == owner) else {
            return Self {
                owner,
                entries: vec![PanelEntry { target, mode: None }],
                at: 0,
            };
        };
        let current = &mut panel.entries[panel.at];
        if current.target.same(&target) {
            if target.at_line() {
                current.mode = None;
            }
            current.target = target;
            return panel;
        }
        panel.entries.truncate(panel.at + 1);
        panel.entries.push(PanelEntry { target, mode: None });
        panel.at = panel.entries.len() - 1;
        panel
    }

    /// Open `target` beside the card only when the card shows `owner`.
    pub fn open_beside(slot: &mut Option<Self>, card: Option<&O>, owner: O, target: T) -> bool {
        if card != Some(&owner) {
            return false;
        }
        *slot = Some(Self::opened(slot.take(), owner, target));
        true
    }

    /// The panel belongs to its session's card: it closes once the card
    /// shows another session or none.
    pub fn keep_beside(slot: &mut Option<Self>, card: Option<&O>) {
        if slot
            .as_ref()
            .is_some_and(|panel| Some(&panel.owner) != card)
        {
            *slot = None;
        }
    }

    pub fn entry(&self) -> &PanelEntry<T, M> {
        &self.entries[self.at]
    }
    /// Change the current entry in place (its view, or the list's scope).
    pub fn entry_mut(&mut self) -> &mut PanelEntry<T, M> {
        &mut self.entries[self.at]
    }
    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }
    pub fn can_go_forward(&self) -> bool {
        self.at + 1 < self.entries.len()
    }
    pub fn back(&mut self) -> bool {
        let moved = self.can_go_back();
        if moved {
            self.at -= 1;
        }
        moved
    }
    pub fn forward(&mut self) -> bool {
        let moved = self.can_go_forward();
        if moved {
            self.at += 1;
        }
        moved
    }
}

#[cfg(test)]
impl<O, T, M> PanelHistory<O, T, M> {
    fn owner(&self) -> &O {
        &self.owner
    }
    fn entries(&self) -> &[PanelEntry<T, M>] {
        &self.entries
    }
    fn at(&self) -> usize {
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Target {
        File {
            path: &'static str,
            line: Option<usize>,
        },
        Changes {
            branch: bool,
        },
    }
    impl PanelTarget for Target {
        fn same(&self, other: &Self) -> bool {
            match (self, other) {
                (Target::File { path: a, .. }, Target::File { path: b, .. }) => a == b,
                (Target::Changes { .. }, Target::Changes { .. }) => true,
                _ => false,
            }
        }
        fn at_line(&self) -> bool {
            matches!(self, Target::File { line: Some(_), .. })
        }
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Mode {
        Diff,
        Source,
    }
    type Panel = PanelHistory<&'static str, Target, Mode>;

    fn file(path: &'static str) -> Target {
        Target::File { path, line: None }
    }
    fn file_at(path: &'static str, line: usize) -> Target {
        Target::File {
            path,
            line: Some(line),
        }
    }
    const CHANGES: Target = Target::Changes { branch: false };
    fn open(panel: Option<Panel>, target: Target) -> Panel {
        Panel::opened(panel, "t1", target)
    }
    fn targets(panel: &Panel) -> Vec<Target> {
        panel.entries().iter().map(|e| e.target.clone()).collect()
    }

    #[test]
    fn opens_the_first_target_for_the_cards_session() {
        let panel = open(None, file("/repo/a.md"));
        assert_eq!(*panel.owner(), "t1");
        assert_eq!(panel.entries().len(), 1);
        assert_eq!(panel.entry().target, file("/repo/a.md"));
        assert_eq!(panel.entry().mode, None);
    }

    #[test]
    fn puts_another_target_after_the_current_one() {
        let panel = open(Some(open(None, file("/repo/a.md"))), file("/repo/b.md"));
        assert_eq!(targets(&panel), [file("/repo/a.md"), file("/repo/b.md")]);
        assert_eq!(panel.at(), 1);
    }

    #[test]
    fn aligns_to_the_same_file_again_without_a_new_step() {
        let mut first = open(None, file("/repo/a.ts"));
        first.entry_mut().mode = Some(Mode::Diff);
        let again = open(Some(first), file_at("/repo/a.ts", 24));
        assert_eq!(again.entries().len(), 1);
        assert_eq!(again.entry().target, file_at("/repo/a.ts", 24));
        // A line opens the file itself, whatever view it was on.
        assert_eq!(again.entry().mode, None);
    }

    #[test]
    fn keeps_the_view_of_the_same_file_clicked_without_a_line() {
        let mut on_diff = open(None, file("/repo/a.ts"));
        on_diff.entry_mut().mode = Some(Mode::Diff);
        let again = open(Some(on_diff), file("/repo/a.ts"));
        assert_eq!(again.entry().mode, Some(Mode::Diff));
        assert_eq!(again.entries().len(), 1);
    }

    #[test]
    fn treats_the_changes_list_as_one_target_whatever_its_scope() {
        let mut branch = open(None, CHANGES);
        branch.entry_mut().target = Target::Changes { branch: true };
        let again = open(Some(branch), CHANGES);
        assert_eq!(again.entries().len(), 1);
        assert!(matches!(
            again.entry().target,
            Target::Changes { branch: false }
        ));
    }

    #[test]
    fn drops_what_was_ahead_when_opening_from_a_step_back() {
        let mut panel = open(Some(open(None, file("/repo/a.md"))), file("/repo/b.md"));
        assert!(panel.back());
        let panel = open(Some(panel), file("/repo/c.md"));
        assert_eq!(targets(&panel), [file("/repo/a.md"), file("/repo/c.md")]);
    }

    #[test]
    fn starts_afresh_for_another_session() {
        let panel = open(Some(open(None, file("/repo/a.md"))), file("/repo/b.md"));
        let panel = Panel::opened(Some(panel), "t2", file("/repo/a.md"));
        assert_eq!(*panel.owner(), "t2");
        assert_eq!(panel.entries().len(), 1);
    }

    #[test]
    fn steps_within_the_history_and_stops_at_its_ends() {
        let mut panel = open(Some(open(None, file("/repo/a.md"))), file("/repo/b.md"));
        assert!(panel.back());
        assert_eq!(panel.entry().target, file("/repo/a.md"));
        assert!(!panel.back());
        assert!(panel.forward());
        assert_eq!(panel.entry().target, file("/repo/b.md"));
        assert!(!panel.forward());
    }

    #[test]
    fn each_step_keeps_its_own_view() {
        let mut panel = open(None, file("/repo/a.md"));
        panel = open(Some(panel), file("/repo/b.md"));
        panel.entry_mut().mode = Some(Mode::Source);
        assert!(panel.back());
        assert_eq!(panel.entry().mode, None);
        assert!(panel.forward());
        assert_eq!(panel.entry().mode, Some(Mode::Source));
    }

    #[test]
    fn stays_while_the_card_shows_its_session() {
        let mut slot = Some(open(None, file("/repo/a.md")));
        Panel::keep_beside(&mut slot, Some(&"t1"));
        assert!(slot.is_some());
    }

    #[test]
    fn closes_when_the_card_moves_to_another_session_or_closes() {
        let mut slot = Some(open(None, file("/repo/a.md")));
        Panel::keep_beside(&mut slot, Some(&"t2"));
        assert!(slot.is_none());
        let mut slot = Some(open(None, file("/repo/a.md")));
        Panel::keep_beside(&mut slot, None);
        assert!(slot.is_none());
    }

    #[test]
    fn closes_when_the_pager_steps_to_another_session() {
        let mut slot = None;
        let order = ["t1", "t2"];
        assert!(Panel::open_beside(
            &mut slot,
            Some(&order[0]),
            "t1",
            file("/repo/a.md")
        ));
        Panel::keep_beside(&mut slot, Some(&order[1]));
        assert!(slot.is_none());
    }

    #[test]
    fn opens_beside_the_card_of_the_session_that_asked_only() {
        let mut slot: Option<Panel> = None;
        assert!(!Panel::open_beside(
            &mut slot,
            None,
            "t1",
            file("/repo/a.md")
        ));
        assert!(slot.is_none());
        assert!(!Panel::open_beside(
            &mut slot,
            Some(&"t1"),
            "t2",
            file("/repo/a.md")
        ));
        assert!(slot.is_none());
        assert!(Panel::open_beside(
            &mut slot,
            Some(&"t1"),
            "t1",
            file("/repo/a.md")
        ));
        assert_eq!(slot.as_ref().map(|p| *p.owner()), Some("t1"));
    }
}
