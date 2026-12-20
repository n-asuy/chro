//! The session screen (desktop: single-agent-session.tsx): the header with the
//! title, find and the right panel, the branch chip, the conversation with its
//! prompts pinned while their replies scroll, and under it the notices, the
//! pending approval and the composer row.
mod approvals;
pub mod artifact;
mod colors;
mod composer;
pub mod find;
mod header;
pub mod layout;
pub mod markdown;
mod media;
mod motion;
mod notices;
pub mod prompt_content;
pub mod question_flow;
mod queue;
mod rows;
mod sheets;

use crate::screens::dock::Panels;
use crate::screens::home::composer::{ComposerModel, ComposerView, Draft};
use crate::screens::sessions::store::{self as workspaces, Workspace};
use crate::screens::system::SystemContext;
use crate::services::composer::{ComposedMessage, Delivery};
use crate::services::conversation::cloud_result::CloudResult;
use crate::services::conversation::links::LinkScope;
use crate::services::conversation::{
    ApprovalResponse, ConflictBanner, ConversationFeed, ConversationService, Entry, EntryKind,
    History, OriginHistory, PendingApproval, PendingFollowUp, SessionConversation, SessionFacts,
};
use crate::shell::{Shell, Toast, DEFAULT_DURATION};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::text_input::TextInput;
use crate::ui::{icon, Action};
use chrono::{DateTime, Utc};
use domain_rules::flags::Flag;
use gpui::{
    div, list, prelude::*, px, AnyView, App, Context, Entity, FollowMode, Global, IntoElement,
    ListAlignment, ListOffset, ListState, Pixels, SharedString, Subscription, Task, WeakEntity,
    Window,
};
use layout::{Segment, Steps};
use media::{SessionMedia, Viewer};
use question_flow::QuestionFlow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What Back does: the workspace's navigator pops this screen.
pub type OnBack = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Rows the list draws beyond the viewport, so a fling does not outrun layout.
const OVERDRAW: f32 = 800.;

/// One row of the conversation list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// "Load earlier history".
    HistoryLoader,
    /// A turn's prompt card; an inherited one belongs to the session this one continues.
    Prompt { entry: Entry, inherited: bool },
    /// Assistant text, a system or error message; `actions` on a turn's final reply.
    Entry {
        entry: Entry,
        actions: Option<MessageActions>,
    },
    Steps {
        steps: Steps,
        /// The approval the card under the conversation answers.
        dialog: Option<String>,
    },
    /// A digest continuation: the source's last prompt and reply, muted.
    Digest {
        user: Option<String>,
        assistant: Option<String>,
    },
    /// The boundary above a continued session's own turns.
    ForkBoundary { source_id: String, title: String },
    /// The space under the last turn.
    Foot,
}

/// The time, Copy and "Continue in a new session from here" of a turn's final reply.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageActions {
    pub time: Option<DateTime<Utc>>,
    pub copy: String,
    /// The run a continuation from this turn anchors at; None for an inherited turn.
    pub continue_run: Option<String>,
}

impl Row {
    /// What identifies a row across updates.
    pub fn key(&self) -> &str {
        match self {
            Self::HistoryLoader => "history-loader",
            Self::Prompt { entry, .. } | Self::Entry { entry, .. } => &entry.id,
            Self::Steps { steps, .. } => &steps.id,
            Self::Digest { .. } => "origin-digest",
            Self::ForkBoundary { .. } => "fork-boundary",
            Self::Foot => "foot",
        }
    }
}

/// The rows of `conversation`, and for each the row of its turn's prompt: the
/// history loader, the turns the session continues (or their digest) above the
/// fork boundary, then the session's own turns.
pub fn build_rows(conversation: &SessionConversation) -> (Vec<Row>, Vec<Option<usize>>) {
    let approval_on_card = match &conversation.pending_approval {
        Some(PendingApproval::Mcp { approval_id, .. }) => Some(approval_id.as_str()),
        _ => None,
    };
    let dialog = conversation
        .pending_approval
        .as_ref()
        .map(|a| a.approval_id().to_owned());
    let mut rows = Vec::new();
    let mut prompts = Vec::new();
    if conversation.has_earlier_history {
        rows.push(Row::HistoryLoader);
        prompts.push(None);
    }
    if let Some(origin) = &conversation.continuation {
        match &origin.history {
            OriginHistory::Native(inherited) => {
                for turn in layout::turns(inherited, None) {
                    push_turn(&mut rows, &mut prompts, turn, true, true, &dialog);
                }
            }
            OriginHistory::Digest { user, assistant } => {
                rows.push(Row::Digest {
                    user: user.clone(),
                    assistant: assistant.clone(),
                });
                prompts.push(None);
            }
        }
        rows.push(Row::ForkBoundary {
            source_id: origin.source_session_id.clone(),
            title: origin.link_title().to_owned(),
        });
        prompts.push(None);
    }
    let turns = layout::turns(&conversation.entries, approval_on_card);
    let count = turns.len();
    for (index, turn) in turns.into_iter().enumerate() {
        let shows_actions = layout::shows_message_actions(index, count, conversation.is_running());
        push_turn(&mut rows, &mut prompts, turn, shows_actions, false, &dialog);
    }
    rows.push(Row::Foot);
    prompts.push(None);
    (rows, prompts)
}

/// Turns an Inbox session card shows (`crates/shell/src/inbox.rs::CARD_CONVERSATION_TURNS`).
pub const CARD_CONVERSATION_TURNS: usize = 2;

/// Tail rows for an embedded Inbox card: the session's last two turns, keeping
/// streaming output and pending approvals live without loading earlier history.
pub fn build_card_rows(conversation: &SessionConversation) -> (Vec<Row>, Vec<Option<usize>>) {
    let approval_on_card = match &conversation.pending_approval {
        Some(PendingApproval::Mcp { approval_id, .. }) => Some(approval_id.as_str()),
        _ => None,
    };
    let dialog = conversation
        .pending_approval
        .as_ref()
        .map(|a| a.approval_id().to_owned());
    let mut rows = Vec::new();
    let mut prompts = Vec::new();
    let all_turns = layout::turns(&conversation.entries, approval_on_card);
    let skip = all_turns.len().saturating_sub(CARD_CONVERSATION_TURNS);
    let tail: Vec<_> = all_turns.into_iter().skip(skip).collect();
    let count = tail.len();
    for (index, turn) in tail.into_iter().enumerate() {
        let shows_actions = layout::shows_message_actions(index, count, conversation.is_running());
        push_turn(&mut rows, &mut prompts, turn, shows_actions, false, &dialog);
    }
    rows.push(Row::Foot);
    prompts.push(None);
    (rows, prompts)
}

fn push_turn(
    rows: &mut Vec<Row>,
    prompts: &mut Vec<Option<usize>>,
    turn: layout::Turn,
    shows_actions: bool,
    inherited: bool,
    dialog: &Option<String>,
) {
    let prompt_row = turn.prompt.as_ref().map(|_| rows.len());
    if let Some(prompt) = turn.prompt {
        rows.push(Row::Prompt {
            entry: prompt,
            inherited,
        });
        prompts.push(prompt_row);
    }
    for segment in turn.segments {
        rows.push(match segment {
            Segment::Steps(steps) => Row::Steps {
                steps,
                dialog: dialog.clone(),
            },
            Segment::Entry(entry) => {
                let actions = (shows_actions
                    && turn.last_assistant.as_deref() == Some(entry.id.as_str()))
                .then(|| MessageActions {
                    time: turn.reply_time,
                    copy: entry
                        .kind
                        .assistant_content()
                        .unwrap_or_default()
                        .to_owned(),
                    continue_run: (!inherited && !entry.run_id.is_empty())
                        .then(|| entry.run_id.clone()),
                });
                Row::Entry { entry, actions }
            }
        });
        prompts.push(prompt_row);
    }
}

/// Where the reader left a conversation: a row and how far into it.
#[derive(Clone, Debug, PartialEq)]
struct ReadingPosition {
    key: String,
    offset: Pixels,
}

/// What the screen keeps of each session across visits, as the desktop keeps
/// a draft per session: the composer, what was opened, where the reader was.
#[derive(Default)]
struct SessionMemory {
    composer: Option<Entity<ComposerModel>>,
    steps_open: HashMap<String, bool>,
    tools_open: HashSet<String>,
    prompts_open: HashSet<String>,
    queue_collapsed: bool,
    pending: Option<PendingFollowUp>,
    position: Option<ReadingPosition>,
    last: Option<SessionConversation>,
}

#[derive(Default)]
struct SessionMemories(HashMap<String, SessionMemory>);

impl Global for SessionMemories {}

/// What the session screen needs of the workspace around it.
pub struct SessionContext {
    pub service: ConversationService,
    pub shell: Shell,
    /// Takes the screen off the navigation stack (Back).
    pub on_back: OnBack,
    /// The right dock: files that path links open, the dock the header opens.
    /// None where the dock is not offered.
    pub panels: Option<Rc<Panels>>,
    /// The desktop's feature flags and cloud sign-in.
    pub system: Option<SystemContext>,
}

/// The open find bar: its field and the current match.
struct FindState {
    input: Entity<TextInput>,
    index: usize,
}

pub struct SessionScreen {
    session_id: String,
    service: ConversationService,
    shell: Shell,
    /// Takes the screen off the navigation stack (Back).
    on_back: OnBack,
    panels: Option<Rc<Panels>>,
    system: Option<SystemContext>,
    feed: Option<ConversationFeed>,
    /// What the streams say; `shown()` is what the screen shows.
    streamed: SessionConversation,
    pending: Option<PendingFollowUp>,
    rows: Vec<Row>,
    /// For each row, the row of its turn's prompt.
    prompt_rows: Vec<Option<usize>>,
    list: ListState,
    memory: SessionMemory,
    workspace: WeakEntity<Workspace>,
    composer: Entity<ComposerModel>,
    composer_view: Entity<ComposerView>,
    /// The pending question's steps, reset when another question arrives.
    question: Option<(String, QuestionFlow)>,
    other_input: Entity<TextInput>,
    is_submitting: bool,
    is_stopping: bool,
    is_responding: bool,
    is_loading_earlier: bool,
    is_aborting: bool,
    copied: Option<String>,
    /// The reader's place is restored once the rows it names have arrived.
    restore: Option<ReadingPosition>,
    /// Path links, reply images and diagrams, once the session's project is known.
    media: Option<Rc<SessionMedia>>,
    /// An image or a diagram over the whole screen.
    viewer: Option<Viewer>,
    find: Option<FindState>,
    /// The query the current match index was counted for.
    find_query: Option<String>,
    /// The current match waits for its row to arrive before it is revealed.
    reveal_pending: bool,
    /// An older turn requested from the message navigator, scrolled to once its log arrives.
    pending_jump_run: Option<String>,
    /// The title being edited, and the subscription that commits it on blur.
    title_edit: Option<(Entity<TextInput>, Subscription)>,
    queue_edit: Option<queue::QueueEdit>,
    /// The cloud result waiting for a choice, while Cloud is on outside chats.
    cloud_result: Option<CloudResult>,
    /// Whether a turn ran when the cloud result was last read.
    cloud_read: Option<bool>,
    /// Whether this visit's run stream has delivered its initial snapshot.
    runs_synced_on_visit: bool,
    /// Whether the session had an active turn on the previous update.
    was_running: bool,
    /// Embedded inside Inbox: hides outer header/branch row and limits transcript to last 2 turns.
    card_mode: bool,
    _watch: Task<()>,
    _tasks: Vec<Task<()>>,
}

impl SessionScreen {
    pub fn new(
        session_id: String,
        context: SessionContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(session_id, context, false, window, cx)
    }

    pub fn new_card(
        session_id: String,
        context: SessionContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(session_id, context, true, window, cx)
    }

    fn build(
        session_id: String,
        context: SessionContext,
        card_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let SessionContext {
            service,
            shell,
            on_back,
            panels,
            system,
        } = context;
        let mut memory = cx
            .default_global::<SessionMemories>()
            .0
            .remove(&session_id)
            .unwrap_or_default();
        let workspace =
            workspaces::active(cx).expect("a session opens inside the active desktop's workspace");
        let composer = match memory.composer.take() {
            Some(composer) => composer,
            None => Self::make_composer(&session_id, &workspace, cx),
        };
        composer.update(cx, |model, cx| model.load(cx));
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        let composer_view = {
            let this = cx.entity().downgrade();
            let send = this.clone();
            let model = composer.clone();
            let weak = workspace.downgrade();
            cx.new(|cx| {
                ComposerView::new(
                    model,
                    weak,
                    move |window, cx| {
                        send.update(cx, |this, cx| this.submit(window, cx)).ok();
                    },
                    window,
                    cx,
                )
                .with_host(Box::new(move |window, cx| {
                    this.update(cx, |screen, cx| composer::parts(screen, window, cx))
                        .unwrap_or_default()
                }))
            })
        };
        let other_input = TextInput::build(cx, "Describe in your own words…");
        other_input.update(cx, |input, _| input.set_bare(true));
        cx.observe(&other_input, |this: &mut Self, input, cx| {
            let text = input.read(cx).content().to_owned();
            if let Some((_, flow)) = &mut this.question {
                if flow.other_text() != text {
                    flow.set_other_text(text);
                }
            }
            cx.notify();
        })
        .detach();
        // Return in the Other field answers a single-select question with it.
        let this = cx.entity().downgrade();
        other_input.update(cx, |input, _| {
            input.set_on_submit(move |_, window, cx| {
                this.update(cx, |this, cx| {
                    let single = this
                        .question
                        .as_ref()
                        .is_some_and(|(_, flow)| !flow.current().multi_select);
                    if single {
                        approvals::submit_other(this, window, cx);
                    }
                })
                .ok();
            })
        });

        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let feed = service.open(&session_id);
        let initial_feed = feed.current();
        let runs_synced_on_visit = initial_feed.is_loaded;
        let streamed = memory.last.take().unwrap_or(initial_feed);
        let pending = memory
            .pending
            .take()
            .filter(|p| !p.is_answered_by(&streamed));
        let summary_running = workspace
            .read(cx)
            .session(&session_id)
            .is_some_and(|s| s.is_running);
        let is_active_turn = pending.is_some() || streamed.is_running() || summary_running;
        composer.update(cx, |model, cx| {
            model.set_running(streamed.is_running() || summary_running, cx)
        });
        let restore = if card_mode || is_active_turn {
            memory.position = None;
            None
        } else {
            memory.position.take()
        };
        if restore.is_some() {
            list.pause_following_tail();
        }
        let mut receiver = feed.receiver();
        let watch = cx.spawn_in(window, async move |this, cx| {
            while receiver.changed().await.is_ok() {
                let value = receiver.borrow_and_update().clone();
                if this
                    .update_in(cx, |this, _, cx| this.receive(value, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        cx.on_release(|this: &mut Self, cx| this.remember(cx))
            .detach();
        if let Some(system) = &system {
            crate::services::model::notify_on_change(system.flags.changes(), cx);
            crate::services::model::notify_on_change(system.cloud.changes(), cx);
        }
        cx.observe(&workspace, |this, _, cx| {
            this.on_workspace_changed(cx);
            cx.notify();
        })
        .detach();

        let mut screen = Self {
            session_id,
            service,
            shell,
            on_back,
            panels,
            system,
            feed: Some(feed),
            streamed,
            pending,
            rows: Vec::new(),
            prompt_rows: Vec::new(),
            list,
            memory,
            workspace: workspace.downgrade(),
            composer,
            composer_view,
            question: None,
            other_input,
            is_submitting: false,
            is_stopping: false,
            is_responding: false,
            is_loading_earlier: false,
            is_aborting: false,
            copied: None,
            restore,
            media: None,
            viewer: None,
            find: None,
            find_query: None,
            reveal_pending: false,
            pending_jump_run: None,
            title_edit: None,
            queue_edit: None,
            cloud_result: None,
            cloud_read: None,
            runs_synced_on_visit,
            was_running: is_active_turn,
            card_mode,
            _watch: watch,
            _tasks: Vec::new(),
        };
        screen.sync_rows(cx);
        screen.adopt_project(cx);
        if !card_mode {
            let launch = crate::launch::LaunchOptions::current();
            if let Some(query) = launch.find.filter(|_| {
                launch.focused_session_id.as_deref() == Some(screen.session_id.as_str())
            }) {
                screen.toggle_find(window, cx);
                if let Some(find) = &screen.find {
                    find.input
                        .update(cx, |input, cx| input.set_content(query.clone(), cx));
                }
                screen.find_query = Some(query);
                screen.reveal_pending = true;
            }
        }
        screen
    }

    /// Leaving the screen keeps the draft, what was opened, the reader's place
    /// and the conversation for the next visit; the streams stop with the feed.
    fn remember(&mut self, cx: &mut App) {
        let mut memory = std::mem::take(&mut self.memory);
        memory.composer = Some(self.composer.clone());
        memory.pending = self.pending.take();
        memory.last = Some(self.streamed.clone());
        if !self.card_mode {
            memory.position = (!self.list.is_following_tail())
                .then(|| {
                    let top = self.list.logical_scroll_top();
                    self.rows.get(top.item_ix).map(|row| ReadingPosition {
                        key: row.key().to_owned(),
                        offset: top.offset_in_item,
                    })
                })
                .flatten();
        }
        self.feed = None;
        if let Some(media) = &self.media {
            media.forget();
        }
        cx.default_global::<SessionMemories>()
            .0
            .insert(self.session_id.clone(), memory);
    }

    /// The session's composer: its project as the list knows it, then the
    /// project and runtime the desktop gives for the session.
    fn make_composer(
        session_id: &str,
        workspace: &Entity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Entity<ComposerModel> {
        let (project_id, services) = {
            let workspace = workspace.read(cx);
            let project = workspace
                .session(session_id)
                .map(|s| s.project_id)
                .unwrap_or_default();
            (project, workspace.services.clone())
        };
        let is_scratch = workspace.read(cx).is_scratch(&project_id);
        let composer =
            cx.new(|cx| ComposerModel::for_session(project_id, is_scratch, services.clone(), cx));
        let seeding = services.composer.clone();
        let (session_id, model, workspace) = (
            session_id.to_owned(),
            composer.downgrade(),
            workspace.downgrade(),
        );
        cx.spawn(async move |this, cx| {
            let Ok(seed) = seeding.session_composer(&session_id).await else {
                return;
            };
            this.update(cx, |this, cx| {
                let is_running = this.effective_shown(cx).is_running();
                let is_scratch = workspace
                    .upgrade()
                    .is_some_and(|w| w.read(cx).is_scratch(&seed.project_id));
                model
                    .update(cx, |model, cx| {
                        model.is_scratch = is_scratch;
                        model.seed(seed, is_running, cx);
                    })
                    .ok();
            })
            .ok();
        })
        .detach();
        composer
    }

    /// The conversation as shown: the streams', with a sent follow-up at its end.
    pub fn shown(&self) -> SessionConversation {
        match &self.pending {
            Some(pending) => pending.shown_in(&self.streamed),
            None => self.streamed.clone(),
        }
    }

    /// What the screen draws: `shown()`, enriched while this visit's run stream
    /// is still hydrating with live running state from the workspace session
    /// list and a fallback working sentinel whenever a turn runs over loaded
    /// history without a live trailing step yet.
    pub(super) fn effective_shown(&self, cx: &App) -> SessionConversation {
        let mut shown = self.shown();
        let summary = (!self.runs_synced_on_visit)
            .then(|| self.summary(cx))
            .flatten();
        if let Some(summary) = &summary {
            match &mut shown.facts {
                Some(facts) => {
                    if summary.is_running {
                        facts.is_running = true;
                    }
                    if summary.awaiting_input {
                        facts.awaiting_input = true;
                    }
                }
                None if summary.is_running || summary.awaiting_input => {
                    shown.facts = Some(SessionFacts {
                        title: summary.title.clone().unwrap_or_default(),
                        project_id: summary.project_id.clone(),
                        branch: summary.branch.clone(),
                        worktree: None,
                        is_running: summary.is_running,
                        awaiting_input: summary.awaiting_input,
                        status: summary.status.clone(),
                    });
                }
                None => {}
            }
        }
        let awaiting_input = shown.facts.as_ref().is_some_and(|f| f.awaiting_input)
            || shown.pending_approval.is_some();
        let has_tail_live_step = shown.entries.last().is_some_and(|entry| match &entry.kind {
            EntryKind::Loading(_) => true,
            EntryKind::Tool(tool) => tool.pending_approval_id().is_some(),
            _ => false,
        });
        if shown.is_running()
            && !awaiting_input
            && !shown.entries.is_empty()
            && (!self.runs_synced_on_visit || shown.active_run.is_none())
            && !has_tail_live_step
        {
            let note = self.summary(cx).and_then(|s| s.note).unwrap_or_default();
            shown.entries.push(Entry {
                id: format!("{}:live-working", shown.session_id),
                run_id: shown.active_run.clone().unwrap_or_default(),
                timestamp: None,
                kind: EntryKind::Loading(note),
            });
        }
        shown
    }

    fn on_workspace_changed(&mut self, cx: &mut Context<Self>) {
        if self.runs_synced_on_visit {
            return;
        }
        let shown = self.effective_shown(cx);
        let is_running = shown.is_running() || self.pending.is_some();
        if !self.was_running && is_running {
            self.restore = None;
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to_end();
        }
        self.was_running = is_running;
        self.composer
            .update(cx, |model, cx| model.set_running(shown.is_running(), cx));
        self.sync_rows(cx);
    }

    fn receive(&mut self, incoming: SessionConversation, cx: &mut Context<Self>) {
        if incoming.is_loaded {
            self.runs_synced_on_visit = true;
        }
        let incoming = self.streamed.keeping_loaded_turns(incoming);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.is_answered_by(&incoming))
        {
            self.pending = None;
        }
        match &incoming.pending_approval {
            Some(PendingApproval::Question {
                approval_id,
                questions,
            }) => {
                if self.question.as_ref().map(|(id, _)| id) != Some(approval_id) {
                    self.question =
                        Some((approval_id.clone(), QuestionFlow::new(questions.clone())));
                    self.other_input
                        .update(cx, |input, cx| input.set_content("", cx));
                }
            }
            _ => self.question = None,
        }
        self.streamed = incoming;
        let shown = self.effective_shown(cx);
        let is_running = shown.is_running() || self.pending.is_some();
        if !self.was_running && is_running {
            self.restore = None;
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to_end();
        }
        self.was_running = is_running;
        self.composer
            .update(cx, |model, cx| model.set_running(shown.is_running(), cx));
        self.sync_rows(cx);
        self.adopt_project(cx);
        if self.reveal_pending {
            self.reveal_match(cx);
        }
        cx.notify();
    }

    /// Once the session's project is known: the media its replies name, and
    /// the cloud result outside chats.
    fn adopt_project(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self.project_id(cx) else {
            return;
        };
        if self.media.is_none() {
            let links = self.service.path_links(LinkScope {
                project_id,
                session_id: Some(self.session_id.clone()),
            });
            self.media = Some(SessionMedia::new(
                links,
                self.panels.clone(),
                cx.entity().downgrade(),
            ));
        }
        if self.cloud_result.is_none() {
            let result = self.service.cloud_result(&self.session_id);
            crate::services::model::notify_on_change(result.changes(), cx);
            self.cloud_result = Some(result);
        }
    }

    /// The session's project: from the session list, else from the session's own facts.
    fn project_id(&self, cx: &App) -> Option<String> {
        self.summary(cx)
            .map(|s| s.project_id)
            .or_else(|| self.streamed.facts.as_ref().map(|f| f.project_id.clone()))
    }

    /// The session as the session list knows it.
    fn summary(&self, cx: &App) -> Option<crate::services::sessions::SessionSummary> {
        self.workspace.upgrade()?.read(cx).session(&self.session_id)
    }

    /// A General chat: no branch, no dock, no cloud result.
    fn is_scratch(&self, cx: &App) -> bool {
        let Some(project) = self.project_id(cx) else {
            return false;
        };
        self.workspace
            .upgrade()
            .is_some_and(|workspace| workspace.read(cx).is_scratch(&project))
    }

    /// The session's worktree was cleaned up; a message restores it.
    fn worktree_deleted(&self, cx: &App) -> bool {
        self.summary(cx).is_some_and(|s| s.worktree_deleted)
    }

    /// A session continues from a turn when it has a checkout to branch: chats,
    /// and git sessions whose worktree is still there.
    fn can_continue(&self, cx: &App) -> bool {
        let branch = self
            .streamed
            .facts
            .as_ref()
            .and_then(|f| f.branch.clone())
            .or_else(|| self.summary(cx).and_then(|s| s.branch));
        !self.worktree_deleted(cx) && (self.is_scratch(cx) || branch.is_some())
    }

    /// The Refs button follows the desktop's `session_references_popover` flag.
    fn offers_references(&self) -> bool {
        self.system
            .as_ref()
            .is_some_and(|s| s.flags.is_enabled(Flag::SessionReferencesPopover))
    }

    /// single-agent-session.tsx: the cloud result shows while Cloud is on, outside chats.
    fn shows_cloud_result(&self, cx: &App) -> bool {
        self.system.as_ref().is_some_and(|s| s.cloud.is_available()) && !self.is_scratch(cx)
    }

    /// Opens another session (a fork's source, a referenced or continued session).
    fn open_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.open_session(&id, window, cx));
        }
    }

    /// Asks the desktop which of `paths` exist (the Refs sheet's paths).
    fn request_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if let Some(media) = self.media.clone() {
            media.want_paths(paths);
            media.flush(cx);
        }
    }

    /// Media arrived (a path resolved, an image loaded, a diagram drawn): rows lay out again.
    fn media_arrived(&mut self, cx: &mut Context<Self>) {
        self.list.remeasure();
        cx.notify();
    }

    /// Brings the list's rows to the conversation shown: both unchanged prefix
    /// and unchanged suffix rows keep their measurements and scroll anchors,
    /// while changed rows are measured again.
    fn sync_rows(&mut self, cx: &App) {
        let shown = self.effective_shown(cx);
        let (rows, prompts) = if self.card_mode {
            build_card_rows(&shown)
        } else {
            build_rows(&shown)
        };
        let was_following = self.list.is_following_tail();
        let top = self.list.logical_scroll_top();
        let anchor_after_loader =
            (!was_following && top.item_ix == 0 && self.rows.first() == Some(&Row::HistoryLoader))
                .then(|| self.rows.get(1).map(|r| r.key().to_owned()))
                .flatten();

        let old_len = self.rows.len();
        let new_len = rows.len();
        let prefix = self
            .rows
            .iter()
            .zip(&rows)
            .take_while(|(old, new)| old.key() == new.key())
            .count();
        let suffix = self.rows[prefix..]
            .iter()
            .rev()
            .zip(rows[prefix..].iter().rev())
            .take_while(|(old, new)| old.key() == new.key())
            .count();
        let old_end = old_len - suffix;
        let new_end = new_len - suffix;
        for index in 0..prefix {
            if self.rows[index] != rows[index] {
                self.list.remeasure_items(index..index + 1);
            }
        }
        if prefix != old_end || prefix != new_end {
            self.list.splice(prefix..old_end, new_end - prefix);
        }
        for offset in 0..suffix {
            let old_ix = old_end + offset;
            let new_ix = new_end + offset;
            if self.rows[old_ix] != rows[new_ix] {
                self.list.remeasure_items(new_ix..new_ix + 1);
            }
        }
        self.rows = rows;
        self.prompt_rows = prompts;

        if let Some(target_run) = &self.pending_jump_run {
            if let Some(index) = self.rows.iter().position(
                |r| matches!(r, Row::Prompt { entry, inherited: false } if entry.run_id == *target_run),
            ) {
                self.list.pause_following_tail();
                self.list.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: px(0.),
                });
                self.pending_jump_run = None;
                self.restore = None;
                return;
            }
        }
        if let Some(first_key) = anchor_after_loader.filter(|_| new_end > old_end) {
            if let Some(index) = self.rows.iter().position(|r| r.key() == first_key) {
                self.list.pause_following_tail();
                self.list.scroll_to(ListOffset {
                    item_ix: index.saturating_sub(1),
                    offset_in_item: px(0.),
                });
            }
        }
        if let Some(position) = &self.restore {
            if let Some(index) = self.rows.iter().position(|r| r.key() == position.key) {
                self.list.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: position.offset,
                });
                self.list.pause_following_tail();
                self.restore = None;
            }
        }
    }

    fn toast(&self, title: &str, description: Option<String>, cx: &mut App) {
        let toast = Toast {
            title: SharedString::from(title.to_owned()),
            description: description.map(SharedString::from),
            action: None,
        };
        self.shell
            .toasts
            .update(cx, |toasts, cx| toasts.show(toast, DEFAULT_DURATION, cx));
    }

    // Actions

    /// Send, or queue while a turn runs or earlier messages wait. Words
    /// being dictated go in first.
    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.composer.read(cx).dictation_target();
        let dictation = crate::bridge::dictation::Dictation::shared(cx);
        if dictation.read(cx).phase().target() != Some(target.as_ref()) {
            self.send_draft(cx);
            return;
        }
        let settle = ComposerModel::settle_dictation(&self.composer, cx);
        let task = cx.spawn(async move |this, cx| {
            if settle.await {
                this.update(cx, |this, cx| this.send_draft(cx)).ok();
            }
        });
        self._tasks.push(task);
    }

    /// Sends what the composer holds; the composer is cleared at once and
    /// given back if the desktop refuses it.
    fn send_draft(&mut self, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx);
        if composer.is_empty(cx) || composer.is_uploading() || self.is_submitting {
            return;
        }
        let message = composer.message(
            self.streamed.uses_worktree,
            self.streamed.branch.target_branch.clone(),
            cx,
        );
        let draft = self.composer.update(cx, |model, cx| model.take_draft(cx));
        self.dispatch(message, Some(draft), cx);
    }

    /// Sends `message` (or queues it while a turn runs or earlier messages
    /// wait); a sent turn shows at once. A refusal takes the turn back and
    /// returns `draft` to the composer.
    fn dispatch(&mut self, message: ComposedMessage, draft: Option<Draft>, cx: &mut Context<Self>) {
        let current = self.effective_shown(cx);
        let delivery = if current.is_running() || !current.queue.is_empty() {
            Delivery::Queue
        } else {
            Delivery::Send
        };
        self.is_submitting = true;
        if delivery == Delivery::Send {
            self.pending = Some(PendingFollowUp::new(message.preview(), &self.streamed));
            self.was_running = true;
        }
        // A send follows the end again: its prompt is the next content.
        self.restore = None;
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.sync_rows(cx);
        let (composer, project) = {
            let model = self.composer.read(cx);
            (model.services().composer.clone(), model.project_id.clone())
        };
        let composer_model = self.composer.clone();
        let shell = self.shell.clone();
        let session_id = self.session_id.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                let payload = composer.payload(&project, &message).await?;
                composer.deliver(&session_id, &payload, delivery).await
            }
            .await;
            cx.update(|cx| {
                if let Some(screen) = this.upgrade() {
                    screen.update(cx, |this, cx| {
                        this.is_submitting = false;
                        if let Err(error) = result {
                            this.pending = None;
                            if let Some(draft) = draft {
                                this.composer
                                    .update(cx, |model, cx| model.restore_draft(draft, cx));
                            }
                            this.sync_rows(cx);
                            this.toast("Failed to send message", Some(error.message), cx);
                        }
                        if let Some(feed) = &this.feed {
                            feed.reload_facts();
                        }
                        cx.notify();
                    });
                } else if let Err(error) = result {
                    if let Some(memory) = cx
                        .default_global::<SessionMemories>()
                        .0
                        .get_mut(&session_id)
                    {
                        memory.pending = None;
                    }
                    if let Some(draft) = draft {
                        composer_model.update(cx, |model, cx| model.restore_draft(draft, cx));
                    }
                    let toast = Toast {
                        title: SharedString::from("Failed to send message"),
                        description: Some(SharedString::from(error.message)),
                        action: None,
                    };
                    shell
                        .toasts
                        .update(cx, |toasts, cx| toasts.show(toast, DEFAULT_DURATION, cx));
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Retry on an error that stopped a turn: prompts the agent to take it up
    /// again with the composer's runtime, leaving the draft as it is.
    fn retry(&mut self, prompt: &str, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_submitting {
            return;
        }
        let message = ComposedMessage {
            text: prompt.to_owned(),
            references: Vec::new(),
            images: Vec::new(),
            runtime: self.composer.read(cx).runtime.clone(),
            use_worktree: self.streamed.uses_worktree,
            target_branch: self.streamed.branch.target_branch.clone(),
            execution_location: None,
        };
        self.dispatch(message, None, cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.is_stopping {
            return;
        }
        self.is_stopping = true;
        let stop = self.service.stop(&self.session_id);
        let task = cx.spawn(async move |this, cx| {
            let result = stop.await;
            this.update(cx, |this, cx| {
                this.is_stopping = false;
                if let Err(error) = result {
                    this.toast("Failed to stop", Some(error.message), cx);
                }
                if let Some(feed) = &this.feed {
                    feed.reload_facts();
                }
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
        cx.notify();
    }

    fn respond(&mut self, approval_id: String, response: ApprovalResponse, cx: &mut Context<Self>) {
        if self.is_responding {
            return;
        }
        self.is_responding = true;
        let call = self.service.respond(&approval_id, &response);
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.is_responding = false;
                if let Err(error) = result {
                    this.toast("Failed to respond", Some(error.message), cx);
                }
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
        cx.notify();
    }

    fn unqueue(&mut self, item_id: String, cx: &mut Context<Self>) {
        let call = self.service.unqueue(&self.session_id, &item_id);
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.toast("Failed to update the queue", Some(error.message), cx);
                }
            })
            .ok();
        });
        self._tasks.push(task);
    }

    pub(super) fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = &self.feed else {
            return;
        };
        if self.is_loading_earlier {
            return;
        }
        self.is_loading_earlier = true;
        // Earlier turns arrive above what the reader looks at.
        self.list.pause_following_tail();
        let load = feed.load_earlier_history();
        let task = cx.spawn(async move |this, cx| {
            load.await;
            this.update(cx, |this, cx| {
                this.is_loading_earlier = false;
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_title(cx);
        (self.on_back)(window, cx);
    }

    /// Opens or closes a row's disclosure and lays the row out again.
    fn toggle(
        &mut self,
        row: usize,
        change: impl FnOnce(&mut SessionMemory),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.memory);
        self.list.remeasure_items(row..row + 1);
        cx.notify();
    }

    /// Jumps to a turn's prompt (the message navigator or pinned prompt), leaving the end.
    pub(super) fn jump_to(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.rows.iter().position(|r| r.key() == key) {
            self.pending_jump_run = None;
            self.list.pause_following_tail();
            self.list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    /// Loads finished turns back through `run_id` and jumps directly to its prompt.
    pub(super) fn jump_to_earlier_run(&mut self, run_id: String, cx: &mut Context<Self>) {
        if let Some(index) = self.rows.iter().position(
            |r| matches!(r, Row::Prompt { entry, inherited: false } if entry.run_id == run_id),
        ) {
            self.pending_jump_run = None;
            self.list.pause_following_tail();
            self.list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
            cx.notify();
            return;
        }
        let Some(feed) = &self.feed else {
            return;
        };
        self.pending_jump_run = Some(run_id.clone());
        self.is_loading_earlier = true;
        self.list.pause_following_tail();
        let load = feed.load_history_through(&run_id);
        let task = cx.spawn(async move |this, cx| {
            load.await;
            this.update(cx, |this, cx| {
                this.is_loading_earlier = false;
                this.sync_rows(cx);
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
        cx.notify();
    }

    /// Re-engages tail-following and scrolls straight to the end of the conversation.
    pub(super) fn follow_tail(&mut self, cx: &mut Context<Self>) {
        self.restore = None;
        self.pending_jump_run = None;
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }
}

impl SessionScreen {
    /// "Continue in a new session from here": the fork opens once it exists.
    fn continue_from(&mut self, run_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let call = self.service.continue_from_run(&run_id, self.is_scratch(cx));
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(id) => this.open_session(id, window, cx),
                Err(_) => this.toast("Could not continue in a new session", None, cx),
            })
            .ok();
        });
        self._tasks.push(task);
    }

    /// Asks before aborting the stopped rebase or merge.
    fn confirm_abort(&mut self, banner: ConflictBanner, cx: &mut Context<Self>) {
        let sheets = self.shell.sheets.clone();
        let screen = cx.entity().downgrade();
        let view: AnyView = cx
            .new(|_| notices::AbortConfirmation {
                banner,
                screen,
                sheets: sheets.clone(),
            })
            .into();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    fn abort_conflict(&mut self, banner: ConflictBanner, cx: &mut Context<Self>) {
        let Some(run) = self.streamed.active_run.clone() else {
            return;
        };
        self.is_aborting = true;
        let call = self.service.abort_conflict(&run);
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.is_aborting = false;
                if let Err(error) = result {
                    let message = error.message.trim();
                    let text = if message.is_empty() {
                        banner.abort_failed()
                    } else {
                        message.to_owned()
                    };
                    this.toast(&text, None, cx);
                }
                if let Some(feed) = &this.feed {
                    feed.reload_branch();
                }
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
        cx.notify();
    }

    /// Reads the cloud result again whenever a turn of the session starts or ends.
    fn refresh_cloud_result(&mut self, cx: &mut Context<Self>) {
        if !self.shows_cloud_result(cx) {
            return;
        }
        let running = self.streamed.is_running();
        if self.cloud_read == Some(running) {
            return;
        }
        let Some(result) = &self.cloud_result else {
            return;
        };
        self.cloud_read = Some(running);
        let refresh = result.refresh();
        cx.spawn(async move |_, _| refresh.await).detach();
    }
}

impl Render for SessionScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        self.refresh_cloud_result(cx);
        if self.reveal_pending {
            self.reveal_match(cx);
        }
        if let Some(media) = &self.media {
            let width = f32::from(window.viewport_size().width);
            media.column.set(width - 2. * rows::GUTTER - 28.);
            media.scale.set(window.scale_factor());
        }
        let shown = self.effective_shown(cx);
        let back: Action = {
            let this = cx.entity().downgrade();
            Box::new(move |window, cx| {
                this.update(cx, |this, cx| this.back(window, cx)).ok();
            })
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .when(!self.card_mode, |screen| {
                screen
                    .child(self.header(&shown, back, window, cx))
                    .when_some(self.chip_row(&shown, cx), |screen, chips| {
                        screen.child(chips)
                    })
            })
            .child(self.conversation_area(&shown, window, cx))
            .child(self.prompt_area(&shown, window, cx))
            .children(media::viewer(self, cx))
    }
}

impl SessionScreen {
    /// The branch chip: branch → target, diff stats, commits behind. A tap
    /// opens Source Control; a long press shows the chip's facts. A chat has none.
    fn chip_row(
        &self,
        shown: &SessionConversation,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let p = cx.palette().clone();
        let colors = colors::ConversationColors::of(cx);
        let facts = shown.facts.as_ref()?;
        if self.is_scratch(cx) {
            return None;
        }
        let branch = facts.branch.clone()?;
        let source_control =
            self.panels
                .clone()
                .zip(self.project_id(cx))
                .map(|(panels, project)| {
                    let session = self.session_id.clone();
                    move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                        let context = crate::screens::dock::DockContext::new(
                            project.clone(),
                            Some(session.clone()),
                            Some(crate::screens::dock::DockPanel::SourceControl),
                        );
                        crate::screens::dock::present(&panels, context, cx);
                    }
                });
        let status = &shown.branch;
        let target = status.target_branch.clone();
        let facts_sheet = sheets::BranchFacts {
            branch: branch.clone(),
            uses_worktree: shown.uses_worktree,
            from: target.clone(),
            short_id: self
                .session_id
                .replace('-', "")
                .chars()
                .take(8)
                .collect::<String>()
                .to_lowercase(),
        };
        let shell = self.shell.clone();
        let chip = div()
            .id("branch-chip")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.border)
            .text_style(TextStyle::new(13.))
            .text_color(p.fg)
            .overflow_hidden()
            .child(icon("git-branch", 15., p.fg))
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(branch.clone()),
            )
            .when_some(target.filter(|t| *t != branch), |chip, target| {
                chip.child(div().text_color(p.t300).child("→")).child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(p.t200)
                        .child(target),
                )
            })
            .when(status.additions > 0 || status.deletions > 0, |chip| {
                chip.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap(px(4.))
                        .text_style(TextStyle::new(12.).mono())
                        .child(
                            div()
                                .text_color(colors.emerald600)
                                .child(format!("+{}", status.additions)),
                        )
                        .child(
                            div()
                                .text_color(colors.red500)
                                .child(format!("-{}", status.deletions)),
                        ),
                )
            })
            .when(status.commits_behind > 0, |chip| {
                chip.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(p.bg80)
                        .text_style(TextStyle::new(11.).weight(500.))
                        .text_color(p.t300)
                        .child(format!("↓{}", status.commits_behind)),
                )
            })
            .when_some(source_control, |chip, open| chip.on_click(open))
            .on_aux_click(move |event, _, cx| {
                if event.is_secondary() {
                    let view: AnyView = cx
                        .new(|_| facts_sheet.clone().with_sheets(shell.sheets.clone()))
                        .into();
                    shell
                        .sheets
                        .update(cx, |sheets, cx| sheets.present(view, false, cx));
                }
            });
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .min_h(px(44.))
                .px(px(16.))
                .pb(px(2.))
                .child(chip)
                .into_any_element(),
        )
    }

    fn conversation_area(
        &mut self,
        shown: &SessionConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = cx.palette().clone();
        let spinner = || {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(fluid_ui::spinner::spinner(p.t300, 26.))
                .into_any_element()
        };
        if shown.entries.is_empty() {
            if let History::Failed(reason) = &shown.history {
                return self.history_failure(reason.clone(), shown.has_earlier_history, cx);
            }
            if !(shown.is_loaded && shown.history != History::Loading) {
                return spinner();
            }
        }
        let this = cx.entity().downgrade();
        let rows = list(self.list.clone(), move |index, window, cx| {
            this.update(cx, |this, cx| this.render_row(index, window, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full();
        let rendered_top = self.list.logical_scroll_top();
        let rendered_following = self.list.is_following_tail();
        let probe_list = self.list.clone();
        let probe_entity = cx.entity().downgrade();
        let sync_probe = gpui::canvas(
            move |_, window, cx| {
                if probe_list.logical_scroll_top() != rendered_top
                    || probe_list.is_following_tail() != rendered_following
                {
                    let entity = probe_entity.clone();
                    window.defer(cx, move |_, cx| {
                        entity.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size(px(0.));
        let pinned = self.pinned_prompt(window, cx);
        let nav = self.message_nav(shown, cx);
        let find_bar = self.find_bar(shown, window, cx);
        let jump_to_latest = self.jump_to_latest_pill(shown, cx);
        div()
            .id("conversation")
            .relative()
            .flex_1()
            .min_h_0()
            .child(rows)
            .child(sync_probe)
            .when_some(pinned, |area, pinned| area.child(pinned))
            .when_some(nav, |area, nav| area.child(nav))
            .when_some(jump_to_latest, |area, pill| area.child(pill))
            .when_some(find_bar, |area, bar| {
                area.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .left(px(12.))
                        .right(px(12.))
                        .child(bar),
                )
            })
            .into_any_element()
    }

    /// Floating bottom indicator when the user has scrolled away from the tail:
    /// shows a live spinner + active step title while a turn runs, or a compact
    /// down-arrow button when idle.
    fn jump_to_latest_pill(
        &self,
        shown: &SessionConversation,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.card_mode || self.list.is_following_tail() || self.rows.len() <= 2 {
            return None;
        }
        let p = cx.palette().clone();
        let live_label = (shown.is_running() || self.pending.is_some()).then(|| {
            self.rows
                .iter()
                .rev()
                .find_map(|row| match row {
                    Row::Steps { steps, .. } if steps.is_live => {
                        Some(steps.header_text().to_owned())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| "In Progress…".to_owned())
        });
        let control = match live_label {
            Some(label) => div()
                .id("jump-to-latest")
                .min_h(px(36.))
                .max_w(px(280.))
                .px(px(12.))
                .rounded_full()
                .bg(p.bg)
                .border_1()
                .border_color(colors::alpha(p.primary, 0.35))
                .shadow(crate::ui::elevation::raised_shadow(cx))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.))
                .active(|s| s.bg(p.pressed))
                .on_click(cx.listener(|this, _, _, cx| this.follow_tail(cx)))
                .child(fluid_ui::spinner::spinner(p.primary, 13.))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .text_color(p.fg)
                        .child(label),
                )
                .child(icon("arrow-down", 13.5, p.primary))
                .into_any_element(),
            None => div()
                .id("jump-to-latest")
                .size(px(36.))
                .rounded_full()
                .bg(p.bg)
                .border_1()
                .border_color(p.border)
                .shadow(crate::ui::elevation::raised_shadow(cx))
                .flex()
                .items_center()
                .justify_center()
                .active(|s| s.bg(p.pressed))
                .on_click(cx.listener(|this, _, _, cx| this.follow_tail(cx)))
                .child(icon("arrow-down", 15., p.t200))
                .into_any_element(),
        };
        Some(
            div()
                .absolute()
                .bottom(px(10.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(control)
                .into_any_element(),
        )
    }

    /// The history could not be loaded: why, and Retry where there is history to ask for.
    fn history_failure(
        &self,
        reason: String,
        can_retry: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = cx.palette().clone();
        let retrying = self.is_loading_earlier;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .px(px(24.))
            .child(
                div()
                    .text_center()
                    .text_style(TextStyle::new(15.))
                    .text_color(p.t300)
                    .child(reason),
            )
            .when(can_retry, |area| {
                area.child(
                    div()
                        .id("history-retry")
                        .min_h(px(44.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .text_style(TextStyle::new(13.).weight(500.))
                        .text_color(p.t300)
                        .when(retrying, |b| b.opacity(0.5))
                        .when(!retrying, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.load_earlier(cx)))
                        })
                        .child("Retry"),
                )
            })
            .into_any_element()
    }

    /// The prompt of the turn under the top edge, pinned while its reply
    /// scrolls under it, pushed up by the next turn's prompt.
    fn pinned_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let top = self.list.logical_scroll_top();
        let prompt_row = (*self.prompt_rows.get(top.item_ix)?)?;
        if prompt_row == top.item_ix && top.offset_in_item <= px(0.) {
            return None;
        }
        let Row::Prompt { entry, .. } = self.rows.get(prompt_row)?.clone() else {
            return None;
        };
        // The next turn's prompt pushes the pinned one up as it arrives.
        let viewport = self.list.viewport_bounds();
        let next_prompt = (top.item_ix + 1..self.rows.len())
            .find(|ix| matches!(self.rows[*ix], Row::Prompt { .. }));
        let shift = next_prompt
            .and_then(|ix| self.list.bounds_for_item(ix))
            .map(|bounds| {
                let height = self
                    .list
                    .measured_heights(prompt_row..prompt_row + 1)
                    .first()
                    .copied()
                    .flatten()
                    .unwrap_or_else(|| rows::estimated_prompt_card_height(self, &entry, window));
                (bounds.top() - viewport.top() - height).min(px(0.))
            })
            .unwrap_or(px(0.));
        Some(
            div()
                .id("pinned-prompt")
                .absolute()
                .top(shift)
                .left_0()
                .right_0()
                .child(rows::prompt_card(
                    self, prompt_row, &entry, true, window, cx,
                ))
                .into_any_element(),
        )
    }

    /// The right-edge rail of past prompts: includes earlier prompts in the run
    /// window whose logs replay on demand, with the currently viewed turn
    /// highlighted. Tapping opens the list to jump to any prompt.
    fn message_nav(
        &self,
        shown: &SessionConversation,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let label_of = |raw: &str| {
            let text = prompt_content::PromptContent::parse(raw).text;
            layout::first_non_empty_line(&text).unwrap_or_else(|| raw.trim().to_owned())
        };
        let loaded_prompts: Vec<(String, String)> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Prompt {
                    entry,
                    inherited: false,
                } => Some((
                    entry.id.clone(),
                    label_of(entry.kind.user_content().unwrap_or_default()),
                )),
                _ => None,
            })
            .collect();
        let top = self.list.logical_scroll_top();
        let current_loaded_key = if self.list.is_following_tail() && top.item_ix >= self.rows.len()
        {
            loaded_prompts.last().map(|(k, _)| k.clone())
        } else {
            let clamped = top.item_ix.min(self.rows.len().saturating_sub(1));
            self.prompt_rows
                .get(clamped)
                .copied()
                .flatten()
                .or_else(|| {
                    (0..=clamped).rev().find(|&ix| {
                        matches!(
                            self.rows.get(ix),
                            Some(Row::Prompt {
                                inherited: false,
                                ..
                            })
                        )
                    })
                })
                .and_then(|ix| match self.rows.get(ix) {
                    Some(Row::Prompt {
                        entry,
                        inherited: false,
                    }) => Some(entry.id.clone()),
                    _ => None,
                })
                .or_else(|| loaded_prompts.last().map(|(k, _)| k.clone()))
        };

        let mut items: Vec<sheets::NavItem> = shown
            .earlier_prompts
            .iter()
            .map(|earlier| sheets::NavItem {
                target: sheets::NavTarget::EarlierRun(earlier.run_id.clone()),
                label: label_of(&earlier.prompt),
                active: false,
            })
            .collect();
        for (key, label) in loaded_prompts {
            let active = current_loaded_key.as_deref() == Some(key.as_str());
            items.push(sheets::NavItem {
                target: sheets::NavTarget::LoadedRow(key),
                label,
                active,
            });
        }
        let has_older_beyond_items = shown.has_earlier_history && shown.earlier_prompts.is_empty();
        if items.len() < 2 && !has_older_beyond_items {
            return None;
        }
        let p = cx.palette().clone();
        let total = items.len();
        let active_index = items
            .iter()
            .position(|item| item.active)
            .unwrap_or_else(|| total.saturating_sub(1));
        const MAX_RAIL_TICKS: usize = 20;
        let tick_count = total.clamp(1, MAX_RAIL_TICKS);
        let active_tick = if total <= 1 {
            0
        } else {
            (active_index * (tick_count - 1) + (total - 1) / 2) / (total - 1)
        };
        let this = cx.entity().downgrade();
        let shell = self.shell.clone();
        Some(
            div()
                .absolute()
                .right(px(2.))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(
                    div()
                        .id("message-nav")
                        .min_w(px(44.))
                        .min_h(px(44.))
                        .px(px(8.))
                        .py(px(10.))
                        .flex()
                        .flex_col()
                        .items_end()
                        .justify_center()
                        .gap(px(6.))
                        .children((0..tick_count).map(|n| {
                            let active = n == active_tick;
                            div()
                                .h(px(2.))
                                .w(px(if active { 16. } else { 10. }))
                                .rounded_full()
                                .bg(if active {
                                    p.fg
                                } else {
                                    colors::alpha(p.t300, 0.4)
                                })
                        }))
                        .on_click(move |_, _, cx| {
                            let view: AnyView = cx
                                .new(|_| sheets::MessageNav {
                                    items: items.clone(),
                                    has_older_beyond_items,
                                    screen: this.clone(),
                                    sheets: shell.sheets.clone(),
                                })
                                .into();
                            shell
                                .sheets
                                .update(cx, |sheets, cx| sheets.present(view, false, cx));
                        }),
                )
                .into_any_element(),
        )
    }

    /// Under the conversation (`.gprompt`): the cloud result, the conflict
    /// banner and the pending approval, then the composer.
    fn prompt_area(
        &mut self,
        shown: &SessionConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = cx.palette().clone();
        let cloud = self
            .shows_cloud_result(cx)
            .then(|| notices::cloud_result(self, cx))
            .flatten();
        let banner = shown
            .branch
            .conflict
            .as_ref()
            .filter(|_| !self.is_scratch(cx))
            .map(|conflict| {
                let banner = ConflictBanner {
                    operation: conflict.operation,
                    branch: shown
                        .facts
                        .as_ref()
                        .and_then(|f| f.branch.clone())
                        .or_else(|| self.summary(cx).and_then(|s| s.branch)),
                    target: shown
                        .branch
                        .target_branch
                        .clone()
                        .unwrap_or_else(|| "main".to_owned()),
                    files: conflict.files.clone(),
                };
                notices::conflict_banner(&banner, self.is_aborting, cx)
            });
        let approval = match &shown.pending_approval {
            Some(PendingApproval::Question { .. }) => approvals::question_card(self, window, cx),
            Some(PendingApproval::Mcp {
                approval_id,
                prompt,
            }) => Some(approvals::mcp_card(self, approval_id, prompt, cx)),
            None => None,
        };
        let cards: Vec<gpui::AnyElement> =
            cloud.into_iter().chain(banner).chain(approval).collect();
        let insets = window.insets().effective();
        let available = (window.viewport_size().height - insets.top - insets.bottom).max(px(200.));
        let other_focused = self.other_input.read(cx).focus_handle().is_focused(window);
        let hide_composer = other_focused && window.insets().ime.bottom > px(0.);
        let max_card = if hide_composer {
            (available - px(64.)).clamp(px(140.), px(400.))
        } else {
            (available * 0.55).clamp(px(140.), px(400.))
        };
        div()
            .flex()
            .flex_col()
            .bg(colors::alpha(p.bg, 0.8))
            .when(!cards.is_empty(), |area| {
                area.child(
                    div()
                        .id("approval-area")
                        .px(px(12.))
                        .pt(px(8.))
                        .when(hide_composer, |d| d.pb(px(8.)))
                        .max_h(max_card)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(cards),
                )
            })
            .when(!hide_composer, |area| {
                area.child(self.composer_view.clone())
            })
            .into_any_element()
    }

    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        // The turns a continued session inherited are dimmed above the boundary.
        let inherited = matches!(
            row,
            Row::Prompt { .. } | Row::Entry { .. } | Row::Steps { .. }
        ) && self
            .rows
            .iter()
            .position(|r| matches!(r, Row::ForkBoundary { .. }))
            .is_some_and(|boundary| index < boundary);
        let element = match row {
            Row::HistoryLoader => rows::history_loader(self, cx),
            Row::Prompt { entry, .. } => rows::prompt_card(self, index, &entry, false, window, cx),
            Row::Entry { entry, actions } => {
                rows::entry_row(self, index, &entry, actions, window, cx)
            }
            Row::Steps { steps, dialog } => rows::steps(self, index, &steps, dialog.as_deref(), cx),
            Row::Digest { user, assistant } => {
                notices::digest_summary(user.as_deref(), assistant.as_deref(), cx)
            }
            Row::ForkBoundary { source_id, title } => {
                notices::fork_boundary(&source_id, &title, cx)
            }
            Row::Foot => div().h(px(16.)).into_any_element(),
        };
        if let Some(media) = self.media.clone() {
            media.flush(cx);
        }
        if inherited {
            div().opacity(0.8).child(element).into_any_element()
        } else {
            element
        }
    }

    /// What a reply's text is shown with: its paths, images and diagrams, the
    /// find matches, and whether it is still being written.
    fn reply_extras(&self, row: usize, entry_id: &str, text: &str, cx: &App) -> markdown::Extras {
        if let Some(media) = &self.media {
            media.want_paths(markdown::path_candidates(&markdown::parse(text)));
        }
        let in_last_turn = !self
            .rows
            .iter()
            .skip(row + 1)
            .any(|r| matches!(r, Row::Prompt { .. }));
        markdown::Extras {
            host: self.media.clone().map(|m| m as Rc<dyn markdown::ReplyHost>),
            find: self.find_highlight(entry_id, cx),
            streaming: self.effective_shown(cx).is_running() && in_last_turn,
        }
    }

    /// What an entry's text highlights while the find bar looks for something.
    fn find_highlight(&self, entry_id: &str, cx: &App) -> Option<find::FindHighlight> {
        let state = self.find.as_ref()?;
        let query = state.input.read(cx).content().to_owned();
        if query.trim().is_empty() {
            return None;
        }
        let active = self
            .find_matches(&query)
            .get(state.index)
            .filter(|m| m.entry_id == entry_id)
            .map(|m| m.local_index);
        Some(find::FindHighlight { query, active })
    }

    /// The matches of `query` in what the conversation shows, the inherited turns first.
    fn find_matches(&self, query: &str) -> Vec<find::Match> {
        let shown = self.shown();
        let inherited = match shown.continuation.as_ref().map(|o| &o.history) {
            Some(OriginHistory::Native(entries)) => entries.clone(),
            _ => Vec::new(),
        };
        let all: Vec<Entry> = inherited.into_iter().chain(shown.entries).collect();
        find::matches(query, &all)
    }

    /// The entry a find match is in.
    fn entry(&self, id: &str) -> Option<Entry> {
        self.rows.iter().find_map(|row| match row {
            Row::Prompt { entry, .. } | Row::Entry { entry, .. } if entry.id == id => {
                Some(entry.clone())
            }
            _ => None,
        })
    }
}

/// `EntryKind` helpers the rows use.
fn is_loading(entry: &Entry) -> bool {
    matches!(entry.kind, EntryKind::Loading(_))
}

#[cfg(test)]
mod tests;
