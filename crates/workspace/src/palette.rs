//! The desktop's command-palette items and cursor state. Which items show,
//! and in what order, is the shared ranking in `domain_rules::palette`;
//! rendering and backend DTOs stay outside this module so the same
//! navigation rules can be exercised by mouse, keyboard, and accessibility
//! actions.

pub use domain_rules::palette::PaletteSectionId;
use domain_rules::palette::{rank_palette, Attention, PaletteEntry, PaletteSessionKey};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommand {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteProject {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteSession {
    pub id: String,
    pub title: String,
    pub project_name: Option<String>,
    pub needs_input: bool,
    /// Unread terminal marker state. `failed` is also the palette's attention
    /// flag; completed results remain in Recent but use the filled blue dot.
    pub failed: bool,
    pub completed: bool,
    pub cleaned: bool,
    pub running: bool,
    /// Stable backend revision for the preview-query cache key.
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteItem {
    Command(PaletteCommand),
    Project(PaletteProject),
    Session(PaletteSession),
}

impl PaletteItem {
    pub fn stable_id(&self) -> String {
        match self {
            Self::Command(command) => format!("command:{}", command.id),
            Self::Project(project) => format!("project:{}", project.id),
            Self::Session(session) => format!("session:{}", session.id),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Command(command) => &command.label,
            Self::Project(project) => &project.name,
            Self::Session(session) => &session.title,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteSection {
    pub id: PaletteSectionId,
    pub items: Vec<PaletteItem>,
}

pub fn build_palette_sections(
    query: &str,
    commands: &[PaletteCommand],
    projects: &[PaletteProject],
    sessions: &[PaletteSession],
) -> Vec<PaletteSection> {
    let command_labels: Vec<&str> = commands
        .iter()
        .map(|command| command.label.as_str())
        .collect();
    let project_names: Vec<&str> = projects
        .iter()
        .map(|project| project.name.as_str())
        .collect();
    let session_keys: Vec<PaletteSessionKey<'_>> = sessions
        .iter()
        .map(|session| PaletteSessionKey {
            title: &session.title,
            project_name: session.project_name.as_deref(),
            attention: if session.needs_input {
                Some(Attention::NeedsInput)
            } else if session.failed {
                Some(Attention::Failed)
            } else {
                None
            },
        })
        .collect();
    rank_palette(query, &command_labels, &project_names, &session_keys)
        .into_iter()
        .map(|section| PaletteSection {
            id: section.id,
            items: section
                .entries
                .into_iter()
                .map(|entry| match entry {
                    PaletteEntry::Command(index) => PaletteItem::Command(commands[index].clone()),
                    PaletteEntry::Project(index) => PaletteItem::Project(projects[index].clone()),
                    PaletteEntry::Session(index) => PaletteItem::Session(sessions[index].clone()),
                })
                .collect(),
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub active_index: usize,
}

impl CommandPaletteState {
    pub fn open(&mut self) {
        if self.open {
            return;
        }
        self.open = true;
        self.query.clear();
        self.active_index = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.active_index = 0;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.active_index = 0;
    }

    pub fn clamp(&mut self, item_count: usize) {
        self.active_index = if item_count == 0 {
            0
        } else {
            self.active_index.min(item_count - 1)
        };
    }

    pub fn move_cursor(&mut self, delta: isize, item_count: usize) {
        self.active_index = if item_count == 0 {
            0
        } else {
            (self.active_index as isize + delta).rem_euclid(item_count as isize) as usize
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, title: &str, project: &str) -> PaletteSession {
        PaletteSession {
            id: id.into(),
            title: title.into(),
            project_name: Some(project.into()),
            needs_input: false,
            failed: false,
            completed: false,
            cleaned: false,
            running: false,
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn reopening_an_open_palette_keeps_query_and_selection() {
        let mut state = CommandPaletteState::default();
        state.open();
        state.set_query("saved search");
        state.active_index = 2;
        state.open();
        assert_eq!(state.query, "saved search");
        assert_eq!(state.active_index, 2);
    }

    #[test]
    fn browse_orders_attention_before_recent_without_duplicates() {
        let mut blocked = session("blocked", "Approve", "alpha");
        blocked.needs_input = true;
        let mut failed = session("failed", "Broken", "alpha");
        failed.failed = true;
        let normal = session("normal", "Recent", "beta");
        let sections = build_palette_sections("", &[], &[], &[blocked, failed, normal]);

        assert_eq!(sections[0].id, PaletteSectionId::Attention);
        assert_eq!(sections[0].items[0].label(), "Approve");
        assert_eq!(sections[0].items[1].label(), "Broken");
        assert_eq!(sections[1].id, PaletteSectionId::Recent);
        assert_eq!(sections[1].items[0].label(), "Recent");
    }

    #[test]
    fn search_ranks_title_prefix_then_substring_then_project() {
        let sessions = vec![
            session("project", "Unrelated", "Alpha team"),
            session("substring", "Ship alpha work", "Beta"),
            session("prefix", "Alphabetize", "Beta"),
        ];
        let sections = build_palette_sections("alpha", &[], &[], &sessions);
        let labels = sections[0]
            .items
            .iter()
            .map(PaletteItem::label)
            .collect::<Vec<_>>();
        assert_eq!(labels, ["Alphabetize", "Ship alpha work", "Unrelated"]);
    }

    #[test]
    fn cursor_wraps_and_query_resets_it() {
        let mut state = CommandPaletteState::default();
        state.open();
        state.move_cursor(-1, 3);
        assert_eq!(state.active_index, 2);
        state.set_query("new");
        assert_eq!(state.active_index, 0);
        state.move_cursor(1, 0);
        assert_eq!(state.active_index, 0);
    }
}
