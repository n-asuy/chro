//! Pure command-palette ranking and cursor state. Rendering and backend DTOs
//! stay outside this module so the same navigation rules can be exercised by
//! mouse, keyboard, and future accessibility actions.

pub const ATTENTION_MAX: usize = 5;
pub const RECENT_MAX: usize = 15;
pub const PROJECT_RESULTS_MAX: usize = 8;
pub const SESSION_RESULTS_MAX: usize = 50;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteSectionId {
    Commands,
    Attention,
    Recent,
    Projects,
    Sessions,
}

impl PaletteSectionId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
            Self::Attention => "Attention",
            Self::Recent => "Recent",
            Self::Projects => "Projects",
            Self::Sessions => "Sessions",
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
    let query = query.trim().to_lowercase();
    let sections = if query.is_empty() {
        browse_sections(commands, sessions)
    } else {
        search_sections(&query, commands, projects, sessions)
    };
    sections
        .into_iter()
        .filter(|section| !section.items.is_empty())
        .collect()
}

fn browse_sections(
    commands: &[PaletteCommand],
    sessions: &[PaletteSession],
) -> Vec<PaletteSection> {
    let commands = commands.iter().cloned().map(PaletteItem::Command).collect();
    let mut needs_input = sessions
        .iter()
        .filter(|session| session.needs_input)
        .cloned()
        .collect::<Vec<_>>();
    let mut failed = sessions
        .iter()
        .filter(|session| !session.needs_input && session.failed)
        .cloned()
        .collect::<Vec<_>>();
    needs_input.append(&mut failed);
    needs_input.truncate(ATTENTION_MAX);
    let attention_ids = needs_input
        .iter()
        .map(|session| session.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    let recent = sessions
        .iter()
        .filter(|session| !attention_ids.contains(session.id.as_str()))
        .take(RECENT_MAX)
        .cloned()
        .map(PaletteItem::Session)
        .collect();

    vec![
        PaletteSection {
            id: PaletteSectionId::Commands,
            items: commands,
        },
        PaletteSection {
            id: PaletteSectionId::Attention,
            items: needs_input.into_iter().map(PaletteItem::Session).collect(),
        },
        PaletteSection {
            id: PaletteSectionId::Recent,
            items: recent,
        },
    ]
}

fn search_sections(
    query: &str,
    commands: &[PaletteCommand],
    projects: &[PaletteProject],
    sessions: &[PaletteSession],
) -> Vec<PaletteSection> {
    let commands = commands
        .iter()
        .filter(|command| contains(&command.label, query))
        .cloned()
        .map(PaletteItem::Command)
        .collect();
    let projects = rank_top(
        projects,
        |project| {
            if prefixed(&project.name, query) {
                2
            } else if contains(&project.name, query) {
                1
            } else {
                0
            }
        },
        PROJECT_RESULTS_MAX,
    )
    .into_iter()
    .map(PaletteItem::Project)
    .collect();
    let sessions = rank_top(
        sessions,
        |session| {
            if prefixed(&session.title, query) {
                3
            } else if contains(&session.title, query) {
                2
            } else if session
                .project_name
                .as_deref()
                .is_some_and(|project| contains(project, query))
            {
                1
            } else {
                0
            }
        },
        SESSION_RESULTS_MAX,
    )
    .into_iter()
    .map(PaletteItem::Session)
    .collect();

    vec![
        PaletteSection {
            id: PaletteSectionId::Commands,
            items: commands,
        },
        PaletteSection {
            id: PaletteSectionId::Projects,
            items: projects,
        },
        PaletteSection {
            id: PaletteSectionId::Sessions,
            items: sessions,
        },
    ]
}

fn contains(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

fn prefixed(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().starts_with(needle)
}

fn rank_top<T: Clone>(items: &[T], score: impl Fn(&T) -> u8, limit: usize) -> Vec<T> {
    let mut ranked = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let score = score(item);
            (score > 0).then(|| (score, index, item.clone()))
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|(score, index, _)| (std::cmp::Reverse(*score), *index));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| item)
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
