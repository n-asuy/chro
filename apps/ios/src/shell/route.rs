//! The screens pushed above the workspace's root tabs.

/// A pushed screen. The root of the stack is the selected tab (`Tab`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    /// The project overview tab ("Home").
    Home {
        project_id: String,
    },
    /// The same launcher titled "New session".
    NewSession {
        project_id: String,
    },
    Session {
        id: String,
    },
    /// "Select workspace", from onboarding or "Open another project".
    FolderPicker(FolderPickerContext),
    /// A screen of the right dock's family (diff, file, gallery, skills, release notes).
    Panel(PanelRoute),
}

/// Screens the right-dock module pushes above the left panel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PanelRoute {
    /// The diff tab of a session's run, optionally scrolled to one file.
    Diff {
        session_id: String,
        path: Option<String>,
    },
    /// A file opened in the editor or a viewer.
    File(FileLocation),
    /// The project's media; a session narrows it to that run's worktree.
    Gallery {
        project_id: String,
        session_id: Option<String>,
    },
    Skills {
        project_id: String,
    },
    /// A registered skill's `SKILL.md`, read only.
    Skill {
        project_id: String,
        id: String,
    },
    MacScreen,
    /// The remote browser on a desktop development server, opened at `path`.
    LocalhostBrowser {
        port: u16,
        path: String,
    },
    ReleaseNotes,
}

/// Which checkout a file belongs to: a session's worktree, or the project's main checkout.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileLocation {
    pub project_id: String,
    pub session_id: Option<String>,
    /// Path relative to the checkout root.
    pub path: String,
    /// 1-based line to reveal (search results).
    pub line: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FolderPickerContext {
    Onboarding,
    OpenProject,
}

impl Route {
    /// The session this screen shows: the conversation, or its diff, files and gallery.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Route::Session { id } | Route::Panel(PanelRoute::Diff { session_id: id, .. }) => {
                Some(id)
            }
            Route::Panel(PanelRoute::File(location)) => location.session_id.as_deref(),
            Route::Panel(PanelRoute::Gallery { session_id, .. }) => session_id.as_deref(),
            Route::Home { .. }
            | Route::NewSession { .. }
            | Route::FolderPicker(_)
            | Route::Panel(
                PanelRoute::Skills { .. }
                | PanelRoute::Skill { .. }
                | PanelRoute::MacScreen
                | PanelRoute::LocalhostBrowser { .. }
                | PanelRoute::ReleaseNotes,
            ) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_of_a_session_knows_it() {
        let file = |session: Option<&str>| {
            Route::Panel(PanelRoute::File(FileLocation {
                project_id: "p".into(),
                session_id: session.map(str::to_owned),
                path: "a.md".into(),
                line: None,
            }))
        };
        assert_eq!(Route::Session { id: "s".into() }.session_id(), Some("s"));
        assert_eq!(
            Route::Panel(PanelRoute::Diff {
                session_id: "s".into(),
                path: None
            })
            .session_id(),
            Some("s")
        );
        assert_eq!(file(Some("s")).session_id(), Some("s"));
        assert_eq!(file(None).session_id(), None);
        assert_eq!(
            Route::Home {
                project_id: "p".into()
            }
            .session_id(),
            None
        );
        assert_eq!(Route::Panel(PanelRoute::ReleaseNotes).session_id(), None);
    }
}
