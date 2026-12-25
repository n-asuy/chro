//! Where the user is: the destination, the conversations opened on top of
//! it, the sheet or menu over them, and which field the keyboard types into.
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Sessions,
    Inbox,
    Automations,
    Search,
}

impl Tab {
    pub const ALL: [Self; 4] = [Self::Sessions, Self::Inbox, Self::Automations, Self::Search];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Inbox => "Inbox",
            Self::Automations => "Automations",
            Self::Search => "Search",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sheet {
    /// The questions a session waits on.
    Questions(String),
    References(String),
}

/// The Inbox's filter chips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxFilter {
    NeedsYou,
    Unread,
    All,
}

/// The field the keyboard types into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Composer(String),
    /// The free answer of a session's question.
    Other(String),
}

#[derive(Clone, Debug)]
pub struct Navigation {
    pub tab: Tab,
    /// Conversations opened over the tab, the top one shown.
    pub stack: Vec<String>,
    pub sheet: Option<Sheet>,
    /// The app bar's overflow menu is open.
    pub menu: bool,
    pub field: Option<Field>,
    pub drafts: HashMap<String, String>,
    /// The keyboard is composing (pre-edit text) in the field.
    pub composing: bool,
    pub inbox_filter: InboxFilter,
    /// Delegators whose sessions are hidden in the list.
    pub collapsed: HashSet<String>,
    /// Delegators showing every finished delegation in the list.
    pub unfolded: HashSet<String>,
    /// The References sheet shows every finished delegation.
    pub lineage_unfolded: bool,
    /// The References sheet lists each session that refers to this one.
    pub referrers_open: bool,
    /// Conversations whose delegation steps are folded.
    pub folded_steps: HashSet<String>,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            tab: Tab::Sessions,
            stack: Vec::new(),
            sheet: None,
            menu: false,
            field: None,
            drafts: HashMap::new(),
            composing: false,
            inbox_filter: InboxFilter::All,
            collapsed: HashSet::new(),
            unfolded: HashSet::new(),
            lineage_unfolded: false,
            referrers_open: false,
            folded_steps: HashSet::new(),
        }
    }
}

impl Navigation {
    pub fn current(&self) -> Option<&str> {
        self.stack.last().map(String::as_str)
    }

    pub fn select(&mut self, tab: Tab) {
        self.tab = tab;
        self.stack.clear();
        self.close_overlays();
    }

    /// Opens a conversation; one waiting on a question shows it at once.
    pub fn open(&mut self, id: &str, waiting: bool) {
        self.close_overlays();
        if self.current() != Some(id) {
            self.stack.push(id.to_owned());
        }
        if waiting {
            self.sheet = Some(Sheet::Questions(id.to_owned()));
        }
    }

    pub fn present(&mut self, sheet: Sheet) {
        self.menu = false;
        self.field = None;
        self.lineage_unfolded = false;
        self.referrers_open = false;
        self.sheet = Some(sheet);
    }

    fn close_overlays(&mut self) {
        self.menu = false;
        self.sheet = None;
        self.field = None;
    }

    /// The system Back: the menu, then the sheet, then the conversation,
    /// then back to the first destination. False leaves the app.
    pub fn back(&mut self) -> bool {
        if self.menu {
            self.menu = false;
        } else if self.sheet.is_some() {
            self.sheet = None;
            self.field = None;
        } else if self.stack.pop().is_some() {
            self.field = None;
        } else if self.tab != Tab::Sessions {
            self.tab = Tab::Sessions;
        } else {
            return false;
        }
        true
    }

    /// The text of the composer of `id`.
    pub fn draft(&self, id: &str) -> &str {
        self.drafts.get(id).map_or("", String::as_str)
    }

    pub fn toggle<T: Eq + std::hash::Hash + Clone>(set: &mut HashSet<T>, value: &T) {
        if !set.remove(value) {
            set.insert(value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_closes_the_innermost_layer_first() {
        let mut nav = Navigation::default();
        nav.select(Tab::Inbox);
        nav.open("a", true);
        nav.menu = true;
        assert!(nav.back());
        assert!(!nav.menu);
        assert_eq!(nav.sheet, Some(Sheet::Questions("a".into())));
        assert!(nav.back());
        assert_eq!(nav.sheet, None);
        assert_eq!(nav.current(), Some("a"));
        assert!(nav.back());
        assert_eq!(nav.current(), None);
        assert!(nav.back());
        assert_eq!(nav.tab, Tab::Sessions);
        assert!(!nav.back());
    }

    #[test]
    fn opening_the_shown_conversation_again_does_not_stack_it() {
        let mut nav = Navigation::default();
        nav.open("a", false);
        nav.open("a", false);
        nav.open("b", false);
        assert_eq!(nav.stack, ["a", "b"]);
    }

    #[test]
    fn a_new_sheet_starts_folded_and_drops_the_keyboard() {
        let mut nav = Navigation {
            lineage_unfolded: true,
            field: Some(Field::Composer("a".into())),
            ..Default::default()
        };
        nav.present(Sheet::References("a".into()));
        assert!(!nav.lineage_unfolded);
        assert_eq!(nav.field, None);
    }

    #[test]
    fn selecting_a_destination_leaves_the_open_conversations() {
        let mut nav = Navigation::default();
        nav.open("a", false);
        nav.select(Tab::Inbox);
        assert!(nav.stack.is_empty());
    }
}
