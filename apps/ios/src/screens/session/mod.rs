//! The session screen (desktop: single-agent-session.tsx): the conversation
//! over the whole screen with its prompts pinned while their replies scroll,
//! and floating over it the header, and at the bottom the notices, the pending
//! approval, the branch and references chips and the composer.
mod activity;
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
mod relations;
mod rows;
mod sheets;

use crate::screens::dock::Panels;
use crate::screens::home::composer::{ComposerModel, ComposerView, Draft};
use crate::screens::sessions::store::{self as workspaces, Workspace};
use crate::screens::system::SystemContext;
use crate::services::composer::{ComposedMessage, Delivery, RuntimeChoice, SessionComposer};
use crate::services::conversation::cloud_result::{self, CloudResult};
use crate::services::conversation::links::LinkScope;
use crate::services::conversation::{
    ApprovalResponse, BranchPoint, ConflictBanner, ConversationFeed, ConversationService, Entry,
    EntryKind, History, PendingApproval, PendingFollowUp, Reference, Relation, RunTime,
    SessionConversation, SessionFacts,
};
use crate::services::sessions::ARCHIVED_STATUS;
use crate::shell::{Shell, Toast, DEFAULT_DURATION};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::glass;
use crate::ui::text_input::TextInput;
use crate::ui::{icon, Action};
use chrono::{DateTime, TimeDelta, Utc};
use domain_rules::flags::Flag;
use gpui::{
    div, list, prelude::*, px, AnyView, App, Context, Entity, FollowMode, Global, IntoElement,
    ListAlignment, ListOffset, ListState, Pixels, SharedString, Subscription, Task, WeakEntity,
    Window,
};
use layout::{Decision, Segment, Steps};
use media::{SessionMedia, Viewer};
use question_flow::QuestionFlow;
use relations::Relative;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// What Back does: the workspace's navigator pops this screen.
pub type OnBack = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Rows the list draws beyond the viewport, so a fling does not outrun layout.
const OVERDRAW: f32 = 800.;
/// How far the page's fade reaches below the header and above the composer.
const FADE: f32 = crate::ui::floating_bar::FADE;
/// How long the rail of past prompts stays once scrolling stops.
const RAIL_LINGER: Duration = Duration::from_millis(1200);

/// One row of the conversation list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// "Load earlier history".
    HistoryLoader,
    /// A turn's prompt card; an inherited one belongs to the session this one continues.
    Prompt { entry: Entry, inherited: bool },
    /// Delegated sessions reported back; it opens a turn as a prompt does.
    Report { entry: Entry, text: String },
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
    /// An approval or a question the user settled, on one line that opens.
    Decision(Decision),
    /// Where a continued session branched off; its own turns follow.
    ForkPoint { point: BranchPoint, title: String },
    /// The sessions a turn delegated.
    Delegated {
        key: String,
        sessions: Vec<Relative>,
    },
    /// The session that delegated this one, or one that branched off after
    /// the turn above.
    Related {
        key: String,
        relation: Relation,
        id: String,
        title: String,
    },
    /// The space under the last turn.
    Foot,
}

/// The turn's times, Copy and "Continue in a new session from here" of a turn's final reply.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageActions {
    pub time: Option<DateTime<Utc>>,
    /// How long the turn's run took, once it has finished.
    pub worked: Option<TimeDelta>,
    pub copy: String,
    /// The run a continuation from this turn anchors at; None for an inherited turn.
    pub continue_run: Option<String>,
}

impl Row {
    /// What identifies a row across updates.
    pub fn key(&self) -> &str {
        match self {
            Self::HistoryLoader => "history-loader",
            Self::Prompt { entry, .. } | Self::Report { entry, .. } | Self::Entry { entry, .. } => {
                &entry.id
            }
            Self::Steps { steps, .. } => &steps.id,
            Self::Decision(decision) => &decision.id,
            Self::ForkPoint { .. } => "fork-point",
            Self::Delegated { key, .. } | Self::Related { key, .. } => key,
            Self::Foot => "foot",
        }
    }

    /// The row a turn begins with.
    fn opens_turn(&self) -> bool {
        matches!(self, Self::Prompt { .. } | Self::Report { .. })
    }

    /// The row the session's own turn of `run_id` begins with.
    fn opens_run(&self, run_id: &str) -> bool {
        match self {
            Self::Prompt {
                entry,
                inherited: false,
            }
            | Self::Report { entry, .. } => entry.run_id == run_id,
            _ => false,
        }
    }
}

/// The rows of `conversation`, and for each the row of its turn's prompt: the
/// history loader, the turns carried over from the source, the point the session
/// branched off, then its own turns with the sessions they delegated and
/// those that continue from them.
pub fn build_rows(
    conversation: &SessionConversation,
    relatives: &[Relative],
) -> (Vec<Row>, Vec<Option<usize>>) {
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
    for delegator in relations::with(relatives, Relation::DelegatedFrom) {
        rows.push(related_row(delegator));
        prompts.push(None);
    }
    if let Some(origin) = &conversation.continuation {
        for turn in layout::turns(&origin.inherited, None) {
            push_turn(
                &mut rows,
                &mut prompts,
                turn,
                true,
                true,
                &dialog,
                &conversation.run_times,
                &[],
            );
        }
        let point = origin.point.clone();
        let title = relations::with(relatives, Relation::ContinuedFrom)
            .find(|source| source.id == point.source_session_id)
            .map(|source| source.title.clone())
            .or_else(|| point.source_title.clone())
            .unwrap_or_else(|| "another session".to_owned());
        rows.push(Row::ForkPoint { point, title });
        prompts.push(None);
    }
    let turns = layout::turns(&conversation.entries, approval_on_card);
    let count = turns.len();
    for (index, turn) in turns.into_iter().enumerate() {
        let shows_actions = layout::shows_message_actions(
            index,
            count,
            conversation.is_running() || conversation.pending_approval.is_some(),
        );
        push_turn(
            &mut rows,
            &mut prompts,
            turn,
            shows_actions,
            false,
            &dialog,
            &conversation.run_times,
            relatives,
        );
    }
    rows.push(Row::Foot);
    prompts.push(None);
    (rows, prompts)
}

fn related_row(session: &Relative) -> Row {
    Row::Related {
        key: format!("related:{}", session.id),
        relation: session.relation,
        id: session.id.clone(),
        title: session.title.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_turn(
    rows: &mut Vec<Row>,
    prompts: &mut Vec<Option<usize>>,
    turn: layout::Turn,
    shows_actions: bool,
    inherited: bool,
    dialog: &Option<String>,
    run_times: &HashMap<String, RunTime>,
    relatives: &[Relative],
) {
    // The message actions appear once the turn has finished, and so does its
    // folded work.
    let turn = if shows_actions { turn.settled() } else { turn };
    let run = turn.run_id().map(str::to_owned);
    let delegated = run
        .as_ref()
        .and_then(|run| run_times.get(run))
        .map(|time| relations::delegated_during(relatives, time))
        .unwrap_or_default();
    let delegated_at = relations::delegated_position(&turn, &delegated);
    let mut delegated = (!delegated.is_empty()).then(|| Row::Delegated {
        key: format!("delegated:{}", run.as_deref().unwrap_or_default()),
        sessions: delegated,
    });
    // A report is not pinned over its turn: only the user's own words are.
    let mut prompt_row = None;
    if let Some(prompt) = turn.prompt {
        rows.push(match &prompt.kind {
            EntryKind::DelegationReport(text) => Row::Report {
                text: text.clone(),
                entry: prompt,
            },
            _ => {
                prompt_row = Some(rows.len());
                Row::Prompt {
                    entry: prompt,
                    inherited,
                }
            }
        });
        prompts.push(prompt_row);
    }
    let segments = turn.segments.into_iter().enumerate();
    for (index, segment) in segments {
        if index == delegated_at {
            if let Some(row) = delegated.take() {
                rows.push(row);
                prompts.push(prompt_row);
            }
        }
        rows.push(match segment {
            Segment::Steps(mut steps) => {
                steps.running = !shows_actions;
                Row::Steps {
                    steps,
                    dialog: dialog.clone(),
                }
            }
            Segment::Decision(decision) => Row::Decision(decision),
            Segment::Entry(entry) => {
                let actions = (shows_actions
                    && turn.last_assistant.as_deref() == Some(entry.id.as_str()))
                .then(|| MessageActions {
                    time: turn.reply_time,
                    worked: run_times.get(&entry.run_id).and_then(RunTime::worked),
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
    let continued = relations::with(relatives, Relation::ContinuedIn)
        .filter(|session| run.is_some() && session.fork.as_ref().map(|f| &f.run_id) == run.as_ref())
        .map(related_row);
    for row in delegated.into_iter().chain(continued) {
        rows.push(row);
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
    started: Option<RuntimeChoice>,
    location: Option<String>,
    composer: Option<Entity<ComposerModel>>,
    steps_open: HashMap<String, bool>,
    tools_open: HashSet<String>,
    explorations_open: HashSet<String>,
    prompts_open: HashSet<String>,
    /// Turns whose delegated sessions are folded away.
    delegations_closed: HashSet<String>,
    queue_collapsed: bool,
    pending: Option<PendingFollowUp>,
    position: Option<ReadingPosition>,
    /// The turn another session's screen asks the next visit to open at.
    open_at: Option<String>,
    last: Option<Rc<SessionConversation>>,
}

#[derive(Default)]
struct SessionMemories(HashMap<String, SessionMemory>);

impl Global for SessionMemories {}

pub(crate) fn remember_start(
    id: &str,
    runtime: RuntimeChoice,
    location: Option<String>,
    cx: &mut App,
) {
    let memory = cx
        .default_global::<SessionMemories>()
        .0
        .entry(id.to_owned())
        .or_default();
    memory.started = Some(runtime);
    memory.location = location;
}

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
    references_enabled: bool,
    _feature_watch: Option<gpui::Task<()>>,
    feed: Option<ConversationFeed>,
    /// What the streams say; `shown()` is what the screen shows.
    streamed: Rc<SessionConversation>,
    pending: Option<PendingFollowUp>,
    arrivals: motion::Arrivals,
    reader_moved: bool,
    /// The related sessions as they stand now.
    relatives: Vec<Relative>,
    /// Those of them the session list holds.
    held_relatives: HashSet<String>,
    rows: Vec<Row>,
    /// For each row, the row of its turn's prompt.
    prompt_rows: Vec<Option<usize>>,
    list: ListState,
    plan_jump: Option<activity::PlanJump>,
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
    cloud_result: CloudResult,
    /// Current turn state and the reads scoped to it, cancelled on a transition.
    cloud_read: Option<(bool, Task<()>)>,
    location_read: Option<Task<()>>,
    /// Whether this visit's run stream has delivered its initial snapshot.
    runs_synced_on_visit: bool,
    /// Whether the session had an active turn on the previous update.
    was_running: bool,
    /// How much of the bottom the floating prompt area covers, as last laid out.
    covered_bottom: Pixels,
    /// The rail of past prompts shows until this ends: the list was just scrolled.
    rail_shown: Option<Task<()>>,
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
        composer.update(cx, |model, cx| {
            if let Some(runtime) = memory.started.take() {
                model.seed(
                    SessionComposer {
                        project_id: model.project_id.clone(),
                        runtime: Some(runtime),
                        has_run: true,
                    },
                    true,
                    cx,
                );
            }
            model.load(cx);
        });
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
        let scrolled = cx.entity().downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            scrolled.update(cx, |this, cx| this.show_rail(cx)).ok();
        });
        let feed = service.open(&session_id);
        let initial_feed = feed.current();
        let runs_synced_on_visit = initial_feed.is_loaded;
        let streamed = memory.last.take().unwrap_or_else(|| Rc::new(initial_feed));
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
        let open_at = memory.open_at.take();
        let restore = if is_active_turn {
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
            let mut last = None;
            while let Some(value) =
                motion::next_snapshot(&mut receiver, last, cx.background_executor()).await
            {
                last =
                    motion::streaming(&value).map(|id| (id.to_owned(), std::time::Instant::now()));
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
        let (references_enabled, feature_watch) = system.map_or_else(Default::default, |system| {
            let mut flags = system.flags.changes();
            let initial = system.flags.is_enabled(Flag::SessionReferencesPopover);
            let watch = cx.spawn(async move |this, cx| {
                while flags.changed().await.is_ok() {
                    let enabled = system.flags.is_enabled(Flag::SessionReferencesPopover);
                    if this
                        .update(cx, |this, cx| {
                            if this.references_enabled != enabled {
                                this.references_enabled = enabled;
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            (initial, Some(watch))
        });
        cx.observe(&workspace, |this, _, cx| {
            this.on_workspace_changed(cx);
            cx.notify();
        })
        .detach();
        let connection = workspace.read(cx).connection.clone();
        cx.observe(&connection, |this, _, cx| {
            this.cloud_read = None;
            this.location_read = None;
            cx.notify();
        })
        .detach();

        let mut screen = Self {
            cloud_result: service.cloud_result(&session_id),
            session_id,
            service,
            shell,
            on_back,
            panels,
            references_enabled,
            _feature_watch: feature_watch,
            feed: Some(feed),
            streamed,
            pending,
            arrivals: Default::default(),
            reader_moved: false,
            relatives: Vec::new(),
            held_relatives: HashSet::new(),
            rows: Vec::new(),
            prompt_rows: Vec::new(),
            plan_jump: None,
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
            cloud_read: None,
            location_read: None,
            runs_synced_on_visit,
            was_running: is_active_turn,
            covered_bottom: px(0.),
            rail_shown: None,
            _watch: watch,
            _tasks: Vec::new(),
        };
        screen.sync_rows(cx);
        screen.adopt_project(cx);
        if let Some(run_id) = open_at {
            screen.restore = None;
            screen.jump_to_earlier_run(run_id, cx);
        }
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
        memory.pending = self.pending.take();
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
        Rc::unwrap_or_clone(self.shared_shown())
    }

    // Rendering the screen, composer and individual replies can all read the
    // same snapshot. Only local additions need their own copy.
    fn shared_shown(&self) -> Rc<SessionConversation> {
        match &self.pending {
            Some(pending) => Rc::new(pending.shown_in(&self.streamed)),
            None => self.streamed.clone(),
        }
    }

    /// What the screen draws: `shown()`, enriched while this visit's run stream
    /// is still hydrating with live running state from the workspace session
    /// list and a fallback working sentinel whenever a turn runs over loaded
    /// history without a live trailing step yet.
    pub(super) fn effective_shown(&self, cx: &App) -> Rc<SessionConversation> {
        let mut shown = self.shared_shown();
        if let Some(summary) = (!self.runs_synced_on_visit)
            .then(|| self.summary(cx))
            .flatten()
            .filter(|s| s.is_running || s.awaiting_input)
        {
            let shown = Rc::make_mut(&mut shown);
            if let Some(facts) = &mut shown.facts {
                facts.is_running |= summary.is_running;
                facts.awaiting_input |= summary.awaiting_input;
            } else {
                shown.facts = Some(SessionFacts {
                    title: summary.title.unwrap_or_default(),
                    project_id: summary.project_id,
                    branch: summary.branch,
                    worktree: None,
                    is_running: summary.is_running,
                    awaiting_input: summary.awaiting_input,
                    status: summary.status,
                });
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
            let shown = Rc::make_mut(&mut shown);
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
        self.reread_gone_relatives(cx);
        if self.runs_synced_on_visit {
            if self.read_relatives(cx) != self.relatives {
                self.sync_rows(cx);
            }
            return;
        }
        let shown = self.effective_shown(cx);
        let is_running = shown.is_running() || self.pending.is_some();
        if !self.was_running && is_running && !self.reader_moved {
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
            if let Some((key, _)) = &mut self.arrivals.prompt {
                if let Some(prompt) = incoming
                    .entries
                    .iter()
                    .rev()
                    .find(|e| e.kind.user_content().is_some())
                {
                    key.clone_from(&prompt.id);
                }
            }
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
        if incoming.references != self.streamed.references {
            self.follow_delegated(&incoming.references, cx);
        }
        self.streamed = Rc::new(incoming);
        let shown = self.effective_shown(cx);
        let is_running = shown.is_running() || self.pending.is_some();
        if !self.was_running && is_running && !self.reader_moved {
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

    /// Once the session's project is known, follow the media its replies name.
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

    /// The desktop does not answer: what the screen holds stays, and nothing
    /// can be sent. The workspace is gone only while the app switches desktops.
    fn is_offline(&self, cx: &App) -> bool {
        self.workspace
            .upgrade()
            .is_some_and(|w| !w.read(cx).connection.read(cx).is_connected())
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
        self.references_enabled
    }

    /// Opens another session (a fork's source, a referenced or continued session).
    fn open_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.open_session(&id, window, cx));
        }
    }

    /// Opens another session at the turn of `run_id`.
    fn open_session_at(
        &mut self,
        id: String,
        run_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.default_global::<SessionMemories>()
            .0
            .entry(id.clone())
            .or_default()
            .open_at = run_id;
        self.open_session(id, window, cx);
    }

    /// The related sessions: the references as read, with what the session
    /// list says of them now.
    fn read_relatives(&self, cx: &App) -> Vec<Relative> {
        let workspace = self.workspace.upgrade();
        let held = workspace.iter().flat_map(|w| w.read(cx).held());
        relations::relatives(&self.session_id, &self.streamed.references, held)
    }

    /// A related session that left the session list was archived or deleted:
    /// the references say what it is now.
    fn reread_gone_relatives(&mut self, cx: &App) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let related: HashSet<&str> = self.relatives.iter().map(|r| r.id.as_str()).collect();
        let held: HashSet<String> = workspace
            .read(cx)
            .held()
            .filter(|s| related.contains(s.id.as_str()))
            .map(|s| s.id.clone())
            .collect();
        let gone = !self.held_relatives.is_subset(&held);
        self.held_relatives = held;
        if let Some(feed) = self.feed.as_ref().filter(|_| gone) {
            feed.reload_references();
        }
    }

    /// Keeps the delegated sessions in the held list, so each one's state is
    /// followed from here on. Archived ones no longer change.
    fn follow_delegated(&self, references: &[Reference], cx: &mut Context<Self>) {
        let ids: Vec<String> = references
            .iter()
            .filter_map(|reference| match reference {
                Reference::Session {
                    session,
                    relation: Relation::DelegatedTo,
                    ..
                } if session.status != ARCHIVED_STATUS => Some(session.id.clone()),
                _ => None,
            })
            .collect();
        let Some(workspace) = self.workspace.upgrade().filter(|_| !ids.is_empty()) else {
            return;
        };
        let sessions = workspace.read(cx).services.sessions.clone();
        cx.spawn(async move |_, _| sessions.hold(&ids).await)
            .detach();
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
        self.relatives = self.read_relatives(cx);
        let (rows, prompts) = build_rows(&shown, &self.relatives);
        self.arrivals.observe(&self.rows, &rows, &shown);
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
        // The first row holds the space under the header.
        let first = |rows: &[Row]| rows.first().map(|row| row.key().to_owned());
        let first_changed = first(&self.rows) != first(&rows);
        let was_first = first(&self.rows)
            .filter(|_| first_changed)
            .and_then(|key| rows.iter().position(|row| row.key() == key));
        self.rows = rows;
        self.prompt_rows = prompts;
        if first_changed {
            for index in was_first.into_iter().chain([0]) {
                self.list.remeasure_items(index..index + 1);
            }
        }

        if let Some(target_run) = &self.pending_jump_run {
            if let Some(index) = self.rows.iter().position(|r| r.opens_run(target_run)) {
                self.land_on(index);
                // A turn kept from the last visit may leave until its log
                // arrives: it is landed on again until everything has.
                if !self.is_loading_earlier {
                    self.pending_jump_run = None;
                }
                self.restore = None;
                return;
            }
        }
        if let Some(first_key) = anchor_after_loader.filter(|_| new_end > old_end) {
            if let Some(index) = self.rows.iter().position(|r| r.key() == first_key) {
                self.land_on(index.saturating_sub(1));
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
        if self.cloud_result.blocks_send() {
            return;
        }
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
        if self.cloud_result.blocks_send()
            || composer.is_empty(cx)
            || composer.is_uploading()
            || self.is_submitting
            || self.is_offline(cx)
        {
            return;
        }
        let message = composer.message(
            self.streamed.uses_worktree,
            self.streamed.branch.target_branch.clone(),
            cx,
        );
        let draft = self.composer.update(cx, |model, cx| model.take_draft(cx));
        crate::bridge::haptics::light_impact();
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
            self.arrivals.prompt = Some((
                format!("{}:pending-prompt", self.streamed.session_id),
                std::time::Instant::now(),
            ));
            self.pending = Some(PendingFollowUp::new(message.preview(), &self.streamed));
            self.was_running = true;
        }
        // A send follows the end again: its prompt is the next content.
        self.sync_rows(cx);
        self.follow_tail(cx);
        let (composer, project) = {
            let model = self.composer.read(cx);
            (model.services().composer.clone(), model.project_id.clone())
        };
        let cloud_result = self.cloud_result.clone();
        let composer_model = self.composer.clone();
        let shell = self.shell.clone();
        let session_id = self.session_id.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                let payload = composer.payload(&project, &message).await?;
                if cloud_result.blocks_send() {
                    return Err(crate::api::ApiError::new(
                        server_contract::operator::ErrorCode::InvalidRequest,
                        cloud_result::text::HINT,
                    ));
                }
                composer.deliver(&session_id, &payload, delivery).await
            }
            .await;
            cx.update(|cx| {
                if let Some(screen) = this.upgrade() {
                    screen.update(cx, |this, cx| {
                        this.is_submitting = false;
                        if let Err(error) = result {
                            this.arrivals.prompt = None;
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
        if self.cloud_result.blocks_send() || self.is_submitting || self.is_offline(cx) {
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
        crate::bridge::haptics::medium_impact();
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
        crate::bridge::haptics::selection();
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
            self.land_on(index);
            cx.notify();
        }
    }

    /// How much of the top the floating header covers.
    fn covered_top(&self) -> Pixels {
        px(header::HEIGHT)
    }

    /// Scrolls `row` to the header's lower edge. The list scrolls by its own
    /// top, so the row lands below it, at a negative offset, until
    /// `settle_landing` can say which earlier row is there.
    fn land_on(&mut self, row: usize) {
        self.reader_moved = true;
        self.list.pause_following_tail();
        self.list.scroll_to(ListOffset {
            item_ix: row,
            // The first row holds the space under the header itself.
            offset_in_item: if row == 0 {
                px(0.)
            } else {
                -self.covered_top()
            },
        });
    }

    /// Names the place `land_on` scrolled to by the row at the list's top,
    /// once the rows above the landing are measured. False until then.
    fn settle_landing(&mut self) -> bool {
        let top = self.list.logical_scroll_top();
        if top.offset_in_item >= px(0.) {
            return true;
        }
        let (mut row, mut above) = (top.item_ix, -top.offset_in_item);
        while above > px(0.) && row > 0 {
            let Some(height) = self.measured_height(row - 1) else {
                return false;
            };
            row -= 1;
            above -= height;
        }
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: (-above).max(px(0.)),
        });
        true
    }

    fn measured_height(&self, row: usize) -> Option<Pixels> {
        self.list
            .measured_heights(row..row + 1)
            .first()
            .copied()
            .flatten()
    }

    /// The row at the header's lower edge: the first one the reader sees.
    fn first_visible_row(&self) -> usize {
        let top = self.list.logical_scroll_top();
        let mut bottom = -top.offset_in_item;
        for row in top.item_ix..self.rows.len() {
            let Some(height) = self.measured_height(row) else {
                return row;
            };
            bottom += height;
            if bottom > self.covered_top() {
                return row;
            }
        }
        top.item_ix
    }

    /// The list was scrolled: the rail shows, and leaves once it rests.
    fn show_rail(&mut self, cx: &mut Context<Self>) {
        self.reader_moved = true;
        self.rail_shown = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RAIL_LINGER).await;
            this.update(cx, |this, cx| {
                this.rail_shown = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Loads finished turns back through `run_id` and jumps directly to its prompt.
    pub(super) fn jump_to_earlier_run(&mut self, run_id: String, cx: &mut Context<Self>) {
        let Some(feed) = &self.feed else {
            return;
        };
        let load = feed.load_history_through(&run_id);
        self.pending_jump_run = Some(run_id);
        self.is_loading_earlier = true;
        self.list.pause_following_tail();
        self.sync_rows(cx);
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
    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        crate::bridge::haptics::selection();
        self.follow_tail(cx);
    }

    pub(super) fn follow_tail(&mut self, cx: &mut Context<Self>) {
        self.restore = None;
        self.pending_jump_run = None;
        self.reader_moved = false;
        // Cancel any ongoing scroll animation before pinning the end after Foot.
        self.list.scroll_to(ListOffset {
            item_ix: self.rows.len(),
            offset_in_item: px(0.),
        });
        self.list.set_follow_mode(FollowMode::Tail);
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

    /// The Mac can resolve a hold without starting a turn. Keep reading while
    /// held, including after sign-out, and stop polling when the screen closes.
    fn refresh_cloud_result(&mut self, cx: &mut Context<Self>) {
        if self.is_scratch(cx) || self.is_offline(cx) {
            return;
        }
        let running = self.streamed.is_running();
        if self
            .cloud_read
            .as_ref()
            .is_some_and(|(last, _)| *last == running)
        {
            return;
        }
        let composer = self.composer.read(cx).services().composer.clone();
        let session = self.session_id.clone();
        self.location_read = Some(cx.spawn(async move |this, cx| {
            if let Ok(name) = composer.session_location(&session).await {
                this.update(cx, |this, cx| {
                    this.memory.location = name;
                    cx.notify();
                })
                .ok();
            }
        }));
        let result = self.cloud_result.clone();
        let mut read = result.refresh();
        let task = cx.spawn(async move |this, cx| loop {
            read.await;
            if this.update(cx, |_, cx| cx.notify()).is_err() || !result.blocks_send() {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(5)).await;
            read = result.refresh();
        });
        self.cloud_read = Some((running, task));
    }
}

impl Render for SessionScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        self.refresh_cloud_result(cx);
        if self.reveal_pending {
            self.reveal_match(cx);
        }
        if !self.settle_landing() {
            window.request_animation_frame();
        }
        if let Some(media) = &self.media {
            let width = f32::from(window.viewport_size().width);
            media.column.set(width - 2. * rows::GUTTER);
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
            .child(self.conversation_area(&shown, window, cx))
            .child(self.prompt_area(&shown, window, cx))
            .child(self.header(&shown, back, cx))
            .children(media::viewer(self, cx))
    }
}

impl SessionScreen {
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
        .size_full()
        .pb((self.covered_bottom - px(FADE)).max(px(0.)));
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
        let pinned_height = pinned.as_ref().map_or(px(0.), |(_, height)| *height);
        let rail = self
            .rail_shown
            .is_some()
            .then(|| self.message_rail(cx))
            .flatten();
        let find_bar = self.find_bar(shown, window, cx);
        let jump_to_latest = self.jump_to_latest_pill(shown, cx);
        div()
            .id("conversation")
            .relative()
            .flex_1()
            .min_h_0()
            .child(rows)
            .child(sync_probe)
            .child(crate::ui::floating_bar::top_fade(
                self.covered_top() + pinned_height,
                cx,
            ))
            .children(pinned.map(|(pinned, _)| pinned))
            .children(rail)
            .when_some(jump_to_latest, |area, pill| area.child(pill))
            .when_some(find_bar, |area, bar| {
                area.child(
                    div()
                        .absolute()
                        .top(self.covered_top() + px(4.))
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
        // When a plan is visible the return arrow lives in its progress bar,
        // clear of the transcript even above a tall question card.
        if self.list.is_following_tail()
            || self.rows.len() <= 2
            || activity::live_plan(&self.rows).is_some_and(|(_, _, items)| !items.is_empty())
        {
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
            Some(label) => glass(div(), cx)
                .id("jump-to-latest")
                .debug_selector(|| "jump-to-latest".into())
                .min_h(px(36.))
                .max_w(px(280.))
                .px(px(12.))
                .rounded(px(18.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.))
                .active(|s| s.opacity(0.6))
                .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx)))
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
            None => glass(div(), cx)
                .id("jump-to-latest")
                .debug_selector(|| "jump-to-latest".into())
                .size(px(36.))
                .rounded(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .active(|s| s.opacity(0.6))
                .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx)))
                .child(icon("arrow-down", 15., p.t200))
                .into_any_element(),
        };
        use gpui::AnimationExt;
        let bottom = (self.covered_bottom - px(FADE)).max(px(0.)) + px(10.);
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(control)
                .with_animation(
                    "latest-arrival",
                    gpui::Animation::new(Duration::from_millis(150)),
                    move |pill, t| {
                        let remaining = (1. - t).powi(3);
                        pill.opacity(1. - remaining)
                            .bottom(bottom - px(6. * remaining))
                    },
                )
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

    /// The prompt of the turn under the header, pinned while its reply scrolls
    /// under it, pushed up by the next turn; and how much of it shows.
    fn pinned_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(gpui::AnyElement, Pixels)> {
        let first = self.first_visible_row();
        let prompt_row = (*self.prompt_rows.get(first)?)?;
        if prompt_row == first {
            return None;
        }
        let Row::Prompt { entry, .. } = self.rows.get(prompt_row)?.clone() else {
            return None;
        };
        let (prompt, height) = rows::pinned_prompt(self, &entry, window, cx);
        let edge = self.list.viewport_bounds().top() + self.covered_top();
        let shown = (first + 1..self.rows.len())
            .find(|row| self.rows[*row].opens_turn())
            .and_then(|row| self.list.bounds_for_item(row))
            .map_or(height, |next| (next.top() - edge).clamp(px(0.), height));
        let pinned = div()
            .absolute()
            .top(self.covered_top())
            .left_0()
            .right_0()
            .h(shown)
            .bg(cx.palette().bg)
            .overflow_hidden()
            .child(div().mt(shown - height).child(prompt))
            .into_any_element();
        Some((pinned, shown))
    }

    /// The past prompts to jump to, the one being read marked: those loaded,
    /// and earlier ones of the run window whose logs replay on demand. None
    /// where there is nowhere to jump.
    fn message_nav(&self, cx: &mut Context<Self>) -> Option<sheets::MessageNav> {
        let shown = self.effective_shown(cx);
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
            let clamped = self
                .first_visible_row()
                .min(self.rows.len().saturating_sub(1));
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
        Some(sheets::MessageNav {
            items,
            has_older_beyond_items,
            screen: cx.entity().downgrade(),
            sheets: self.shell.sheets.clone(),
        })
    }

    /// Opens the list of past prompts.
    pub(super) fn show_message_nav(&mut self, cx: &mut Context<Self>) {
        let Some(nav) = self.message_nav(cx) else {
            return;
        };
        let view: AnyView = cx.new(|_| nav).into();
        self.shell
            .sheets
            .clone()
            .update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    /// The rail of past prompts at the right edge while the reader scrolls: a
    /// tick each, the one being read marked. A tap opens the list.
    fn message_rail(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let items = self.message_nav(cx)?.items;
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
        Some(
            div()
                .absolute()
                .right(px(2.))
                .top(self.covered_top())
                .bottom(self.covered_bottom)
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
                        .on_click(cx.listener(|this, _, _, cx| this.show_message_nav(cx))),
                )
                .into_any_element(),
        )
    }

    /// Floating over the conversation's end (`.gprompt`): the cloud result, the
    /// conflict banner and the pending approval, the chips, then the composer.
    fn prompt_area(
        &mut self,
        shown: &SessionConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cloud = self
            .cloud_result
            .on_hold()
            .then(|| notices::cloud_result(cx));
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
        // While a turn waits for an answer, its card stands in for the composer.
        let answering = approval.is_some();
        let cards: Vec<gpui::AnyElement> =
            cloud.into_iter().chain(banner).chain(approval).collect();
        let insets = window.insets().effective();
        let available = (window.viewport_size().height - insets.top - insets.bottom).max(px(200.));
        let other_focused = self.other_input.read(cx).focus_handle().is_focused(window);
        let typing = other_focused && window.insets().ime.bottom > px(0.);
        let hide_composer = answering || typing;
        let progress = activity::progress(self, cx);
        let available = if progress.is_some() {
            available - px(activity::PROGRESS_HEIGHT)
        } else {
            available
        };
        let max_card = approvals::card_room(available, typing);
        // Cards are read, not looked through.
        let veil = if cards.is_empty() { 0.92 } else { 0.96 };
        let this = cx.entity().downgrade();
        let measured = self.covered_bottom;
        let measure = gpui::canvas(
            move |bounds, window, cx| {
                let height = bounds.size.height;
                if height != measured {
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.covered_bottom = height;
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let chips = (!hide_composer)
            .then(|| composer::context_chips(self, shown, window, cx))
            .flatten();
        let content = div()
            .id("prompt-area")
            .block_mouse_except_scroll()
            .flex()
            .flex_col()
            .children(progress)
            .when(!cards.is_empty(), |area| {
                area.child(
                    div()
                        .id("approval-area")
                        .px(px(10.))
                        .pt(px(8.))
                        .when(hide_composer, |d| d.pb(px(8.)))
                        .max_h(max_card)
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(cards),
                )
                .when(!hide_composer, |area| area.child(div().h(px(8.))))
            })
            .children(
                chips.map(|chips| div().debug_selector(|| "context-chips".into()).child(chips)),
            )
            .when(!hide_composer, |area| {
                area.child(
                    div()
                        .debug_selector(|| "prompt-composer".into())
                        .child(self.composer_view.clone()),
                )
            });
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .pt(px(FADE))
            .child(measure)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(FADE))
                            .bg(crate::ui::elevation::page_fade(0., veil, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .bg(crate::ui::elevation::page_fade(veil, veil, cx)),
                    ),
            )
            .child(content)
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
        // The turns a continued session was copied with are dimmed above the branch point.
        let inherited = matches!(
            row,
            Row::Prompt { .. }
                | Row::Report { .. }
                | Row::Entry { .. }
                | Row::Steps { .. }
                | Row::Decision(_)
        ) && self
            .rows
            .iter()
            .position(|r| matches!(r, Row::ForkPoint { .. }))
            .is_some_and(|boundary| index < boundary);
        let element = match row {
            Row::HistoryLoader => rows::history_loader(self, cx),
            Row::Prompt { entry, .. } => rows::prompt_card(self, index, &entry, window, cx),
            Row::Report { entry, text } => rows::report_row(self, index, &entry, &text, cx),
            Row::Entry { entry, actions } => {
                rows::entry_row(self, index, &entry, actions, window, cx)
            }
            Row::Steps { steps, dialog } => rows::steps(self, index, &steps, dialog.as_deref(), cx),
            Row::Decision(decision) => rows::decision_row(self, index, &decision, cx),
            Row::ForkPoint { point, title } => relations::fork_point(&point, &title, cx),
            Row::Delegated { key, sessions } => {
                relations::delegated_row(self, index, &key, &sessions, cx)
            }
            Row::Related {
                relation,
                id,
                title,
                ..
            } => relations::related_event(relation, &id, &title, cx),
            Row::Foot => div().h(px(16.)).into_any_element(),
        };
        if let Some(media) = self.media.clone() {
            media.flush(cx);
        }
        let element = if inherited {
            div().opacity(0.8).child(element).into_any_element()
        } else {
            element
        };
        if index == 0 {
            return div()
                .w_full()
                .pt(self.covered_top() + px(8.))
                .child(element)
                .into_any_element();
        }
        element
    }

    /// What a reply's text is shown with: its paths, images and diagrams, the
    /// find matches, and whether it is still being written.
    fn reply_extras(&self, row: usize, entry_id: &str, text: &str, cx: &App) -> markdown::Extras {
        if let Some(media) = &self.media {
            media.want_paths(markdown::path_candidates(&markdown::parse(text)));
        }
        let in_last_turn = !self.rows.iter().skip(row + 1).any(Row::opens_turn);
        markdown::Extras {
            shell: Some(self.shell.clone()),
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
        let inherited = shown
            .continuation
            .map(|origin| origin.inherited)
            .unwrap_or_default();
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

#[cfg(test)]
mod launch_tests {
    use super::*;
    use crate::screens::sessions::store::ActiveWorkspace;
    use crate::services::composer::AgentKind;
    use crate::services::Client;
    use crate::shell::{Sheets, Toasts};
    use gpui::TestAppContext;
    use mobile_link::client::testing::FakeDesk;

    #[gpui::test]
    fn launch_runtime_is_visible_before_the_first_frame_and_survives_empty_runs(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _entered = rt.enter();
        let desk = FakeDesk::new();
        let client = Client::new(desk.link(&desk.offer().device_token), rt.handle().clone());
        cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
        });
        cx.add_window_view(move |window, cx| {
            let shell = Shell {
                sheets: cx.new(|_| Sheets::new(None)),
                toasts: cx.new(|_| Toasts::default()),
            };
            let workspace = cx.new(|cx| Workspace::new(client.clone(), shell.clone(), cx));
            cx.set_global(ActiveWorkspace(workspace.downgrade()));
            let mut runtime = RuntimeChoice::new(AgentKind("ANTIGRAVITY".into()));
            runtime.model = Some("Gemini 4 Neon".into());
            remember_start("s1", runtime.clone(), None, cx);
            let screen = SessionScreen::new(
                "s1".into(),
                SessionContext {
                    service: ConversationService::new(client),
                    shell,
                    on_back: std::rc::Rc::new(|_, _| {}),
                    panels: None,
                    system: None,
                },
                window,
                cx,
            );
            screen.composer.update(cx, |model, cx| {
                assert_eq!(model.runtime, runtime);
                model.seed(
                    SessionComposer {
                        project_id: "p1".into(),
                        runtime: None,
                        has_run: false,
                    },
                    false,
                    cx,
                );
                assert_eq!(model.runtime, runtime);
                assert!(model.locks.runtime_locked);
            });
            screen
        });
    }
}
