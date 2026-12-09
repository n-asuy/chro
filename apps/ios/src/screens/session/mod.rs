//! The session screen (SwiftUI app: Session/SessionScreen.swift,
//! SessionModel.swift; desktop: single-agent-session.tsx): the header with the
//! title, find and the right panel, the branch chip, the conversation with its
//! prompts pinned while their replies scroll, and under it the notices, the
//! pending approval and the composer row.
mod approvals;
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
    History, OriginHistory, PendingApproval, PendingFollowUp, SessionConversation,
};
use crate::services::flags::FeatureFlag;
use crate::shell::{Shell, Toast, DEFAULT_DURATION};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, Action};
use chrono::{DateTime, Utc};
use fluid_ui::text_input::TextInput;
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
    /// The title being edited, and the subscription that commits it on blur.
    title_edit: Option<(Entity<TextInput>, Subscription)>,
    queue_edit: Option<queue::QueueEdit>,
    /// The cloud result waiting for a choice, while Cloud is on outside chats.
    cloud_result: Option<CloudResult>,
    /// Whether a turn ran when the cloud result was last read.
    cloud_read: Option<bool>,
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
            input.set_on_submit(move |_, _, cx| {
                this.update(cx, |this, cx| {
                    let single = this
                        .question
                        .as_ref()
                        .is_some_and(|(_, flow)| !flow.current().multi_select);
                    if single {
                        approvals::submit_other(this, cx);
                    }
                })
                .ok();
            })
        });

        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let feed = service.open(&session_id);
        let streamed = memory.last.take().unwrap_or_else(|| feed.current());
        let restore = memory.position.take();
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
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();

        let mut screen = Self {
            session_id,
            service,
            shell,
            on_back,
            panels,
            system,
            feed: Some(feed),
            streamed,
            pending: None,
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
            title_edit: None,
            queue_edit: None,
            cloud_result: None,
            cloud_read: None,
            _watch: watch,
            _tasks: Vec::new(),
        };
        screen.sync_rows();
        screen.adopt_project(cx);
        let launch = crate::launch::LaunchOptions::current();
        if let Some(query) = launch
            .find
            .filter(|_| launch.focused_session_id.as_deref() == Some(screen.session_id.as_str()))
        {
            screen.toggle_find(window, cx);
            if let Some(find) = &screen.find {
                find.input
                    .update(cx, |input, cx| input.set_content(query.clone(), cx));
            }
            screen.find_query = Some(query);
            screen.reveal_pending = true;
        }
        screen
    }

    /// Leaving the screen keeps the draft, what was opened, the reader's place
    /// and the conversation for the next visit; the streams stop with the feed.
    fn remember(&mut self, cx: &mut App) {
        let mut memory = std::mem::take(&mut self.memory);
        memory.composer = Some(self.composer.clone());
        memory.last = Some(self.streamed.clone());
        memory.position = (!self.list.is_following_tail())
            .then(|| {
                let top = self.list.logical_scroll_top();
                self.rows.get(top.item_ix).map(|row| ReadingPosition {
                    key: row.key().to_owned(),
                    offset: top.offset_in_item,
                })
            })
            .flatten();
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
                let is_running = this.streamed.is_running();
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

    fn receive(&mut self, incoming: SessionConversation, cx: &mut Context<Self>) {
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
        let is_running = self.streamed.is_running();
        self.composer
            .update(cx, |model, cx| model.set_running(is_running, cx));
        self.sync_rows();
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
            .is_some_and(|s| s.flags.is_enabled(FeatureFlag::SessionReferencesPopover))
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

    /// Brings the list's rows to the conversation shown: the rows that stayed
    /// keep their measurements, a changed row is measured again.
    fn sync_rows(&mut self) {
        let (rows, prompts) = build_rows(&self.shown());
        let common = self
            .rows
            .iter()
            .zip(&rows)
            .take_while(|(old, new)| old.key() == new.key())
            .count();
        for (index, (old, new)) in self.rows.iter().zip(&rows).take(common).enumerate() {
            if old != new {
                self.list.remeasure_items(index..index + 1);
            }
        }
        if common < self.rows.len() || common < rows.len() {
            self.list
                .splice(common..self.rows.len(), rows.len() - common);
        }
        self.rows = rows;
        self.prompt_rows = prompts;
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
        let delivery = if self.streamed.is_running() || !self.streamed.queue.is_empty() {
            Delivery::Queue
        } else {
            Delivery::Send
        };
        self.is_submitting = true;
        if delivery == Delivery::Send {
            self.pending = Some(PendingFollowUp::new(message.preview(), &self.streamed));
        }
        // A send follows the end again: its prompt is the next content.
        self.list.set_follow_mode(FollowMode::Tail);
        self.sync_rows();
        let (composer, project) = {
            let model = self.composer.read(cx);
            (model.services().composer.clone(), model.project_id.clone())
        };
        let session_id = self.session_id.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = async {
                let payload = composer.payload(&project, &message).await?;
                composer.deliver(&session_id, &payload, delivery).await
            }
            .await;
            this.update(cx, |this, cx| {
                this.is_submitting = false;
                if let Err(error) = result {
                    this.pending = None;
                    if let Some(draft) = draft {
                        this.composer
                            .update(cx, |model, cx| model.restore_draft(draft, cx));
                    }
                    this.sync_rows();
                    this.toast("Failed to send message", Some(error.message), cx);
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

    fn load_earlier(&mut self, cx: &mut Context<Self>) {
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

    /// Jumps to a turn's prompt (the message navigator), leaving the end.
    fn jump_to(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.rows.iter().position(|r| r.key() == key) {
            self.list.pause_following_tail();
            self.list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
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
        let shown = self.shown();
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
            .child(self.header(&shown, back, window, cx))
            .when_some(self.chip_row(&shown, cx), |screen, chips| {
                screen.child(chips)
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
        let pinned = self.pinned_prompt(window, cx);
        let nav = self.message_nav(cx);
        let find_bar = self.find_bar(shown, window, cx);
        div()
            .id("conversation")
            .relative()
            .flex_1()
            .min_h_0()
            .child(rows)
            .when_some(pinned, |area, pinned| area.child(pinned))
            .when_some(nav, |area, nav| area.child(nav))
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
        let height = self
            .list
            .measured_heights(prompt_row..prompt_row + 1)
            .first()
            .copied()
            .flatten()?;
        // The next turn's prompt pushes the pinned one up as it arrives.
        let viewport = self.list.viewport_bounds();
        let next_prompt = (top.item_ix + 1..self.rows.len())
            .find(|ix| matches!(self.rows[*ix], Row::Prompt { .. }));
        let shift = next_prompt
            .and_then(|ix| self.list.bounds_for_item(ix))
            .map(|bounds| (bounds.top() - viewport.top() - height).min(px(0.)))
            .unwrap_or(px(0.));
        Some(
            div()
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

    /// The right-edge rail of past prompts: one tick per prompt, the newest
    /// longer. Tapping opens the list to jump to one.
    fn message_nav(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let prompts: Vec<(String, String)> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Prompt {
                    entry,
                    inherited: false,
                } => {
                    let text = prompt_content::PromptContent::parse(
                        entry.kind.user_content().unwrap_or_default(),
                    )
                    .text;
                    let label = layout::first_non_empty_line(&text).unwrap_or_else(|| {
                        entry
                            .kind
                            .user_content()
                            .unwrap_or_default()
                            .trim()
                            .to_owned()
                    });
                    Some((entry.id.clone(), label))
                }
                _ => None,
            })
            .collect();
        if prompts.len() < 2 {
            return None;
        }
        let p = cx.palette().clone();
        let count = prompts.len();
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
                        .children((0..count).map(|n| {
                            let active = n + 1 == count;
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
                                    items: prompts.clone(),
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
        let max_card = window.viewport_size().height / 2.;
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
                        .max_h(max_card.min(px(400.)))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(cards),
                )
            })
            .child(self.composer_view.clone())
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
            streaming: self.streamed.is_running() && in_last_turn,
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
