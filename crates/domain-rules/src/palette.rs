//! The command palette's sections and their order.
//!
//! Browsing (an empty query) lists the commands, the sessions that need the
//! user, then a short recency list. Searching ranks commands, projects and
//! sessions: a title prefix beats a title substring beats a match on the
//! session's project name; ties keep the input order.
//!
//! The rules see only the text they match and a session's attention state,
//! and answer with positions into the caller's lists, so every client keeps
//! its own item types.

use std::collections::HashSet;

pub const ATTENTION_MAX: usize = 5;
pub const RECENT_MAX: usize = 15;
pub const PROJECT_RESULTS_MAX: usize = 8;
pub const SESSION_RESULTS_MAX: usize = 50;

/// Why a session belongs in the Attention section. Waiting for the user
/// comes before an unseen failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    NeedsInput,
    Failed,
}

/// What the palette knows about one session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteSessionKey<'a> {
    pub title: &'a str,
    pub project_name: Option<&'a str>,
    pub attention: Option<Attention>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteSectionId {
    Commands,
    Attention,
    Recent,
    Projects,
    Sessions,
}

/// A position in one of the caller's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteEntry {
    Command(usize),
    Project(usize),
    Session(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedSection {
    pub id: PaletteSectionId,
    pub entries: Vec<PaletteEntry>,
}

/// The non-empty sections for `query`. `sessions` are expected most recent
/// first; `projects` are the selectable ones.
pub fn rank_palette(
    query: &str,
    commands: &[&str],
    projects: &[&str],
    sessions: &[PaletteSessionKey<'_>],
) -> Vec<RankedSection> {
    let query = query.trim().to_lowercase();
    let sections = if query.is_empty() {
        browse(commands.len(), sessions)
    } else {
        search(&query, commands, projects, sessions)
    };
    sections
        .into_iter()
        .filter(|section| !section.entries.is_empty())
        .collect()
}

fn browse(commands: usize, sessions: &[PaletteSessionKey<'_>]) -> Vec<RankedSection> {
    let waiting = |attention| {
        sessions
            .iter()
            .enumerate()
            .filter(move |(_, session)| session.attention == Some(attention))
            .map(|(index, _)| index)
    };
    let attention: Vec<usize> = waiting(Attention::NeedsInput)
        .chain(waiting(Attention::Failed))
        .take(ATTENTION_MAX)
        .collect();
    let shown: HashSet<usize> = attention.iter().copied().collect();
    let recent = (0..sessions.len())
        .filter(|index| !shown.contains(index))
        .take(RECENT_MAX)
        .map(PaletteEntry::Session)
        .collect();
    vec![
        RankedSection {
            id: PaletteSectionId::Commands,
            entries: (0..commands).map(PaletteEntry::Command).collect(),
        },
        RankedSection {
            id: PaletteSectionId::Attention,
            entries: attention.into_iter().map(PaletteEntry::Session).collect(),
        },
        RankedSection {
            id: PaletteSectionId::Recent,
            entries: recent,
        },
    ]
}

fn search(
    query: &str,
    commands: &[&str],
    projects: &[&str],
    sessions: &[PaletteSessionKey<'_>],
) -> Vec<RankedSection> {
    let contains = |text: &str| text.to_lowercase().contains(query);
    let prefixed = |text: &str| text.to_lowercase().starts_with(query);
    let commands = (0..commands.len())
        .filter(|&index| contains(commands[index]))
        .map(PaletteEntry::Command)
        .collect();
    let projects = rank_top(projects, PROJECT_RESULTS_MAX, |name| {
        if prefixed(name) {
            2
        } else if contains(name) {
            1
        } else {
            0
        }
    })
    .map(PaletteEntry::Project)
    .collect();
    let sessions = rank_top(sessions, SESSION_RESULTS_MAX, |session| {
        if prefixed(session.title) {
            3
        } else if contains(session.title) {
            2
        } else if session.project_name.is_some_and(contains) {
            1
        } else {
            0
        }
    })
    .map(PaletteEntry::Session)
    .collect();
    vec![
        RankedSection {
            id: PaletteSectionId::Commands,
            entries: commands,
        },
        RankedSection {
            id: PaletteSectionId::Projects,
            entries: projects,
        },
        RankedSection {
            id: PaletteSectionId::Sessions,
            entries: sessions,
        },
    ]
}

/// Positions of the items that score, best first, at most `limit`.
fn rank_top<T>(items: &[T], limit: usize, score: impl Fn(&T) -> u8) -> impl Iterator<Item = usize> {
    let mut ranked: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let score = score(item);
            (score > 0).then_some((score, index))
        })
        .collect();
    ranked.sort_by_key(|&(score, index)| (std::cmp::Reverse(score), index));
    ranked.into_iter().take(limit).map(|(_, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session<'a>(title: &'a str, project: &'a str) -> PaletteSessionKey<'a> {
        PaletteSessionKey {
            title,
            project_name: Some(project),
            attention: None,
        }
    }

    #[test]
    fn browse_orders_attention_before_recent_without_duplicates() {
        let mut failed = session("Broken", "alpha");
        failed.attention = Some(Attention::Failed);
        let mut blocked = session("Approve", "alpha");
        blocked.attention = Some(Attention::NeedsInput);
        let sections = rank_palette(
            "",
            &["New chat"],
            &[],
            &[failed, blocked, session("Recent", "beta")],
        );
        assert_eq!(
            sections,
            [
                RankedSection {
                    id: PaletteSectionId::Commands,
                    entries: vec![PaletteEntry::Command(0)],
                },
                RankedSection {
                    id: PaletteSectionId::Attention,
                    entries: vec![PaletteEntry::Session(1), PaletteEntry::Session(0)],
                },
                RankedSection {
                    id: PaletteSectionId::Recent,
                    entries: vec![PaletteEntry::Session(2)],
                },
            ]
        );
    }

    #[test]
    fn search_ranks_title_prefix_then_substring_then_project() {
        let sessions = [
            session("Unrelated", "Alpha team"),
            session("Ship alpha work", "Beta"),
            session("Alphabetize", "Beta"),
            session("Nothing", "Gamma"),
        ];
        let sections = rank_palette(" ALPHA ", &[], &["Beta", "alpha"], &sessions);
        assert_eq!(
            sections,
            [
                RankedSection {
                    id: PaletteSectionId::Projects,
                    entries: vec![PaletteEntry::Project(1)],
                },
                RankedSection {
                    id: PaletteSectionId::Sessions,
                    entries: vec![
                        PaletteEntry::Session(2),
                        PaletteEntry::Session(1),
                        PaletteEntry::Session(0),
                    ],
                },
            ]
        );
    }

    #[test]
    fn attention_and_recent_are_capped() {
        let mut blocked = session("Blocked", "p");
        blocked.attention = Some(Attention::NeedsInput);
        let sessions: Vec<_> = std::iter::repeat_n(blocked, 7)
            .chain(std::iter::repeat_n(session("Idle", "p"), 20))
            .collect();
        let sections = rank_palette("", &[], &[], &sessions);
        assert_eq!(sections[0].entries.len(), ATTENTION_MAX);
        assert_eq!(sections[1].entries.len(), RECENT_MAX);
        assert_eq!(sections[1].entries[0], PaletteEntry::Session(5));
    }
}
