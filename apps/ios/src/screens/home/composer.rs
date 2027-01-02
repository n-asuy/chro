//! The one composer of the app: the draft, its context references and photos,
//! what the session runs with, and its view, the card with the execution tray
//! above it. Home and New session use it as it is; a session's conversation
//! gives it its queue and its Send / Add to queue / Stop through [`ComposerParts`].
use super::pickers::{
    BranchSheet, CheckoutSheet, ContextLevel, ContextPicker, ContextSheet, LocationSheet,
    ModelSheet,
};
use crate::api::ApiError;
use crate::bridge::dictation::transcript::space_between;
use crate::bridge::dictation::Dictation;
use crate::bridge::photos::{ImageType, PickedPhoto};
use crate::screens::sessions::store::{Workspace, WorkspaceServices};
use crate::services::cloud::CloudAccess;
use crate::services::composer::{
    location_options, resolve_base_branch, AgentKind, BranchOption, CheckoutMode, ComposedMessage,
    Effort, ExecutorLocks, LocationOption, ModelOption, RuntimeChoice, SessionComposer,
    UploadedImage,
};
use crate::services::sessions::{
    ComposerReference, ExecutionLocation, NewSessionRequest, ReferenceKind,
};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::dictation::{self as dictation_ui, composer_target, DeliverWords};
use crate::ui::elevation::glass;
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::text_area::TextArea;
use crate::ui::{glyphs, icon};
use gpui::{
    div, img, prelude::*, px, rgb, AnyElement, AnyView, App, Context, ElementId, Entity, Image,
    ImageFormat, IntoElement, ObjectFit, SharedString, Task, WeakEntity, Window,
};
use std::rc::Rc;
use std::sync::Arc;

/// One line at the phone's width; the desktop's is longer.
pub const PLACEHOLDER: &str = "Message, @ files, / skills";
const COMPOSER_TEXT: TextStyle = TextStyle::new(16.).line_height(1.5);
/// The diameter of the composer's round buttons, and the target around them.
const ROUND: f32 = 32.;
const ROUND_TARGET: f32 = 40.;
/// The field grows to five lines, then scrolls (`lineLimit(1...5)`).
pub const MAX_LINES: usize = 5;

/// What becomes of a picked photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoIntake {
    /// A pill until the session starts, uploaded with it (Home, New session).
    Pill,
    /// Uploaded at once and shown as a tile with its state (a conversation).
    Upload,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PhotoState {
    /// Waits for the session to start.
    Attached,
    Uploading,
    Uploaded(UploadedImage),
    Failed(String),
}

/// A picked photo and where its upload stands.
#[derive(Clone)]
pub struct ComposerPhoto {
    pub id: u64,
    /// `photo-1.png`, `photo-2.jpg`, ...
    pub name: String,
    pub image_type: ImageType,
    pub image: Arc<Image>,
    pub state: PhotoState,
}

impl ComposerPhoto {
    fn new(id: u64, photo: PickedPhoto, state: PhotoState) -> Self {
        let format = match photo.image_type {
            ImageType::Png => ImageFormat::Png,
            ImageType::Jpeg => ImageFormat::Jpeg,
        };
        Self {
            id,
            name: photo.name,
            image_type: photo.image_type,
            image: Arc::new(Image::from_bytes(format, photo.data)),
            state,
        }
    }

    pub fn uploaded(&self) -> Option<&UploadedImage> {
        match &self.state {
            PhotoState::Uploaded(image) => Some(image),
            _ => None,
        }
    }
}

/// What a composer held when it was sent, to give back if the send is refused.
pub struct Draft {
    pub text: String,
    pub references: Vec<ComposerReference>,
    pub photos: Vec<ComposerPhoto>,
}

/// Header and runtime to show until the first updates from the Mac.
pub struct StartedSession {
    pub id: String,
    pub runtime: RuntimeChoice,
    pub location: Option<String>,
}

/// The state of one composer. Home and New session share it per project, so
/// the draft survives leaving and reopening a project's launcher; a session
/// keeps its own for as long as the app runs.
pub struct ComposerModel {
    pub project_id: String,
    pub is_scratch: bool,
    services: WorkspaceServices,
    pub input: Entity<TextArea>,
    /// The text as last seen, to tell a typed `@` or `/` from other edits.
    last_text: String,
    pub references: Vec<ComposerReference>,
    pub photos: Vec<ComposerPhoto>,
    pub photo_intake: PhotoIntake,
    next_photo: u64,
    pub runtime: RuntimeChoice,
    /// What a session's composer may no longer change.
    pub locks: ExecutorLocks,
    /// A session's composer starts from that session's runtime, not the default,
    /// and has no execution tray.
    pub follows_session: bool,
    user_chose_runtime: bool,
    default_load: Option<Task<()>>,
    default_known: bool,
    /// "From": the branch a worktree starts from; None leaves it to the desktop.
    pub base_branch: Option<String>,
    pub branches: Vec<BranchOption>,
    pub use_worktree: bool,
    cloud: Option<CloudAccess>,
    hosts: Vec<server_contract::RemoteHostDetails>,
    host_load: Option<Task<()>>,
    location: ExecutionLocation,
    /// Until the desktop says otherwise, a project's folder is a Git repository.
    pub is_repository: bool,
    pub models: Vec<ModelOption>,
    pub is_sending: bool,
    /// The target the phone's dictation keeps this composer's recording under.
    target: SharedString,
    loading: Option<Task<()>>,
    uploads: Vec<Task<()>>,
}

/// What the view acts on: a typed trigger opens a picker, a failed upload
/// is told (as the desktop's warning toast does).
pub enum ComposerEvent {
    OpenPicker(ContextLevel),
    UploadFailed(String),
}

impl gpui::EventEmitter<ComposerEvent> for ComposerModel {}

impl ComposerModel {
    /// A launcher's composer (Home, New session).
    pub fn new(
        project_id: String,
        is_scratch: bool,
        services: WorkspaceServices,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = TextArea::build(cx);
        let this = cx.entity().downgrade();
        input.update(cx, |input, cx| {
            input.set_placeholder(PLACEHOLDER);
            input.set_placeholder_color(cx.palette().t400);
            input.set_max_lines(MAX_LINES);
            input.set_on_change(move |text, _, cx| {
                let text = text.to_owned();
                this.update(cx, |this, cx| this.edited(text, cx)).ok();
            });
        });
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        let profile = services.sessions.profile_runtime();
        let models = services.composer.cached_models();
        Self {
            project_id,
            is_scratch,
            services,
            input,
            last_text: String::new(),
            references: Vec::new(),
            photos: Vec::new(),
            photo_intake: PhotoIntake::Pill,
            next_photo: 0,
            user_chose_runtime: false,
            default_load: None,
            default_known: profile.is_some(),
            runtime: profile.unwrap_or_else(|| RuntimeChoice::new(AgentKind::claude_code())),
            locks: ExecutorLocks::default(),
            follows_session: false,
            base_branch: None,
            branches: Vec::new(),
            use_worktree: true,
            cloud: None,
            hosts: Vec::new(),
            host_load: None,
            location: ExecutionLocation::Computer,
            is_repository: true,
            models,
            is_sending: false,
            target: composer_target(cx.entity_id()),
            loading: None,
            uploads: Vec::new(),
        }
    }

    /// A session's composer: photos upload at once, the runtime comes from
    /// the session (`seed`), and there is no execution tray.
    pub fn for_session(
        project_id: String,
        is_scratch: bool,
        services: WorkspaceServices,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            photo_intake: PhotoIntake::Upload,
            follows_session: true,
            ..Self::new(project_id, is_scratch, services, cx)
        }
    }

    pub fn services(&self) -> &WorkspaceServices {
        &self.services
    }

    pub fn dictation_target(&self) -> SharedString {
        self.target.clone()
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).content().to_owned()
    }

    pub fn is_empty(&self, cx: &App) -> bool {
        self.text(cx).trim().is_empty() && self.references.is_empty() && self.photos.is_empty()
    }

    /// A photo is still on its way to the desktop.
    pub fn is_uploading(&self) -> bool {
        self.photos.iter().any(|p| p.state == PhotoState::Uploading)
    }

    pub fn can_send(&self, cx: &App) -> bool {
        !self.is_empty(cx) && !self.is_sending
    }

    pub fn efforts(&self) -> Vec<Effort> {
        self.runtime.efforts(&self.models)
    }

    pub fn supports_fast_speed(&self) -> bool {
        self.runtime.supports_fast_speed(&self.models)
    }

    /// The From chip's value until the branches are known.
    pub fn base_branch_label(&self) -> String {
        self.base_branch.clone().unwrap_or_else(|| "main".into())
    }

    fn edited(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(level) = typed_trigger(&self.last_text, &text) {
            cx.emit(ComposerEvent::OpenPicker(level));
        }
        self.last_text = text;
        cx.notify();
    }

    pub fn follow_cloud(&mut self, cloud: CloudAccess, cx: &mut Context<Self>) {
        if !self.is_scratch && !self.follows_session {
            crate::services::model::notify_on_change(cloud.changes(), cx);
            crate::services::model::notify_on_change(cloud.flags().changes(), cx);
            self.cloud = Some(cloud);
        }
    }

    pub(super) fn reload_hosts(&mut self, cx: &mut Context<Self>) {
        if self.is_scratch || self.follows_session {
            return;
        }
        let composer = self.services.composer.clone();
        self.host_load = Some(cx.spawn(async move |this, cx| {
            let hosts = composer.remote_hosts().await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.hosts = hosts;
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn locations(&self) -> Vec<LocationOption> {
        location_options(
            self.cloud.as_ref().is_some_and(CloudAccess::is_available),
            &self.runtime.agent,
            &self.hosts,
        )
    }

    pub(super) fn selected_location<'a>(&self, rows: &'a [LocationOption]) -> &'a LocationOption {
        // The first option is always This Mac, including after changing agents.
        rows.iter()
            .find(|row| row.location == self.location && row.enabled)
            .unwrap_or(&rows[0])
    }

    pub(super) fn pick_location(&mut self, location: ExecutionLocation, cx: &mut Context<Self>) {
        if self
            .locations()
            .iter()
            .any(|row| row.location == location && row.enabled)
        {
            self.location = location;
            cx.notify();
        }
    }

    /// The catalogue; for a launcher also the default runtime of an untouched
    /// draft and the branches.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.reload_hosts(cx);
        let services = self.services.clone();
        if !self.follows_session && !self.user_chose_runtime {
            let composer = services.composer.clone();
            self.default_load = Some(cx.spawn(async move |this, cx| {
                if let Ok(runtime) = composer.default_runtime().await {
                    this.update(cx, |this, cx| this.apply_default(runtime, cx))
                        .ok();
                }
            }));
        }
        let project = (!self.is_scratch && !self.follows_session).then(|| self.project_id.clone());
        self.loading = Some(cx.spawn(async move |this, cx| {
            let models = services.composer.models().await;
            this.update(cx, |this, cx| {
                if !this.user_chose_runtime {
                    this.runtime.resolve_label(&models);
                }
                this.models = models;
                cx.notify();
            })
            .ok();
            if let Some(project) = project {
                if let Ok(loaded) = services.composer.branches(&project).await {
                    this.update(cx, |this, cx| this.apply_branches(loaded, cx))
                        .ok();
                }
            }
        }));
    }

    pub fn apply_default(&mut self, runtime: RuntimeChoice, cx: &mut Context<Self>) {
        if !self.follows_session && !self.user_chose_runtime {
            self.default_load = None;
            self.default_known = true;
            self.runtime = runtime;
            cx.notify();
        }
    }

    /// A session's composer starts from its project and the runtime of its
    /// newest run (the default runtime before the first run).
    pub fn seed(&mut self, seed: SessionComposer, is_running: bool, cx: &mut Context<Self>) {
        self.project_id = seed.project_id;
        if let Some(runtime) = seed.runtime {
            self.runtime = runtime;
        }
        self.locks = ExecutorLocks::new(self.locks.runtime_locked || seed.has_run, is_running);
        cx.notify();
    }

    /// A session's turn started or ended: whether its model can change.
    pub fn set_running(&mut self, is_running: bool, cx: &mut Context<Self>) {
        let locks = ExecutorLocks::new(self.locks.runtime_locked, is_running);
        if locks != self.locks {
            self.locks = locks;
            cx.notify();
        }
    }

    /// use-session-execution-options.ts: the base branch follows the
    /// checked-out one until another is picked. A folder without Git has no
    /// branches and no worktrees to choose.
    pub fn apply_branches(
        &mut self,
        loaded: crate::services::composer::ProjectBranches,
        cx: &mut Context<Self>,
    ) {
        self.is_repository = loaded.is_repository;
        self.branches = loaded.branches;
        if !loaded.is_repository {
            self.use_worktree = false;
            self.base_branch = None;
        } else {
            self.base_branch = resolve_base_branch(self.base_branch.as_deref(), &self.branches);
        }
        cx.notify();
    }

    pub fn reload_branches(&mut self, cx: &mut Context<Self>) {
        if self.is_scratch || self.follows_session {
            return;
        }
        let composer = self.services.composer.clone();
        let project = self.project_id.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(loaded) = composer.branches(&project).await {
                this.update(cx, |this, cx| this.apply_branches(loaded, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub fn pick_runtime(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        if !self.locks.runtime_locked {
            self.user_chose_runtime = true;
            self.runtime.switch_runtime(agent);
            cx.notify();
        }
    }

    pub fn pick_default(&mut self, cx: &mut Context<Self>) {
        self.user_chose_runtime = true;
        self.runtime = RuntimeChoice::new(self.runtime.agent.clone());
        cx.notify();
    }

    pub fn pick_model(&mut self, option: &ModelOption, cx: &mut Context<Self>) {
        self.user_chose_runtime = true;
        self.runtime.pick(option);
        cx.notify();
    }

    pub fn attach(&mut self, reference: ComposerReference, cx: &mut Context<Self>) {
        if !self.references.iter().any(|r| r.key() == reference.key()) {
            self.references.push(reference);
        }
        cx.notify();
    }

    pub fn detach_reference(&mut self, key: &str, cx: &mut Context<Self>) {
        self.references.retain(|r| r.key() != key);
        cx.notify();
    }

    /// Picked photos: pills on a launcher, uploads in a conversation.
    pub fn attach_photos(&mut self, photos: Vec<PickedPhoto>, cx: &mut Context<Self>) {
        for photo in photos {
            let id = self.next_photo;
            self.next_photo += 1;
            let state = match self.photo_intake {
                PhotoIntake::Pill => PhotoState::Attached,
                PhotoIntake::Upload => PhotoState::Uploading,
            };
            self.photos.push(ComposerPhoto::new(id, photo, state));
            if self.photo_intake == PhotoIntake::Upload {
                self.upload(id, cx);
            }
        }
        cx.notify();
    }

    pub fn remove_photo(&mut self, id: u64, cx: &mut Context<Self>) {
        self.photos.retain(|p| p.id != id);
        cx.notify();
    }

    pub fn retry_photo(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(photo) = self.photos.iter_mut().find(|p| p.id == id) {
            photo.state = PhotoState::Uploading;
            self.upload(id, cx);
            cx.notify();
        }
    }

    /// Uploads a photo; a failure becomes the tile's state and an event.
    fn upload(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(photo) = self.photos.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let composer = self.services.composer.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = composer
                .upload_image(
                    &photo.name,
                    photo.image_type.mime(),
                    photo.image.bytes().to_vec(),
                )
                .await;
            this.update(cx, |this, cx| {
                let state = match result {
                    Ok(image) => PhotoState::Uploaded(image),
                    Err(error) => {
                        cx.emit(ComposerEvent::UploadFailed(format!(
                            "Failed to upload {}: {}",
                            photo.name, error.message
                        )));
                        PhotoState::Failed(error.message)
                    }
                };
                if let Some(photo) = this.photos.iter_mut().find(|p| p.id == id) {
                    photo.state = state;
                }
                cx.notify();
            })
            .ok();
        });
        self.uploads.retain(|t| !t.is_ready());
        self.uploads.push(task);
    }

    /// Dictated words at the caret, spaced like typed ones; the caret goes
    /// after them.
    pub fn insert_dictated(&mut self, words: &str, cx: &mut Context<Self>) {
        let (draft, selection) = {
            let input = self.input.read(cx);
            (input.content().to_owned(), input.selected_range())
        };
        let (before, after) = (&draft[..selection.start], &draft[selection.end..]);
        let lead = space_between(before, words);
        let trail = space_between(words, after);
        let text = format!("{before}{lead}{words}{trail}{after}");
        let caret = before.len() + lead.len() + words.len();
        self.last_text = text.clone();
        self.input
            .update(cx, |input, cx| input.set_content_and_caret(text, caret, cx));
        cx.notify();
    }

    /// Before sending: the words being dictated into this composer go in
    /// first. False when they could not be read (the send waits).
    pub fn settle_dictation(this: &Entity<Self>, cx: &mut App) -> Task<bool> {
        let target = this.read(cx).target.clone();
        Dictation::shared(cx).update(cx, |d, cx| d.settle(&target, cx))
    }

    /// The `@`/`/` typed to open the picker is replaced by the pill.
    pub fn consume_trigger(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if text.ends_with('@') || text.ends_with('/') {
            let trimmed = text[..text.len() - 1].to_owned();
            self.last_text = trimmed.clone();
            self.input
                .update(cx, |input, cx| input.set_content(trimmed, cx));
        }
    }

    /// The message a session's next turn carries: the draft, the uploaded
    /// photos, and the runtime picked.
    pub fn message(
        &self,
        use_worktree: bool,
        target_branch: Option<String>,
        cx: &App,
    ) -> ComposedMessage {
        ComposedMessage {
            text: self.text(cx),
            references: self.references.clone(),
            images: self
                .photos
                .iter()
                .filter_map(|p| p.uploaded().cloned())
                .collect(),
            runtime: self.runtime.clone(),
            use_worktree,
            target_branch,
            execution_location: None,
        }
    }

    /// Takes the draft out of the composer (it was sent).
    pub fn take_draft(&mut self, cx: &mut Context<Self>) -> Draft {
        let draft = Draft {
            text: self.text(cx),
            references: std::mem::take(&mut self.references),
            photos: std::mem::take(&mut self.photos),
        };
        self.last_text.clear();
        self.input.update(cx, |input, cx| input.set_content("", cx));
        cx.notify();
        draft
    }

    /// Gives a refused send's draft back, before anything typed since.
    pub fn restore_draft(&mut self, draft: Draft, cx: &mut Context<Self>) {
        let typed = self.text(cx);
        let text = match (draft.text.is_empty(), typed.is_empty()) {
            (_, true) => draft.text,
            (true, false) => typed,
            (false, false) => format!("{}\n{typed}", draft.text),
        };
        self.last_text = text.clone();
        self.input
            .update(cx, |input, cx| input.set_content(text, cx));
        let mut references = draft.references;
        for reference in std::mem::take(&mut self.references) {
            if !references.iter().any(|r| r.key() == reference.key()) {
                references.push(reference);
            }
        }
        self.references = references;
        let mut photos = draft.photos;
        photos.append(&mut self.photos);
        self.photos = photos;
        cx.notify();
    }

    /// Starts the session; on success the draft is cleared. Photos are
    /// uploaded first.
    pub fn send(&mut self, cx: &mut Context<Self>) -> Task<Result<StartedSession, ApiError>> {
        let rows = self.locations();
        let selected = self.selected_location(&rows);
        let location =
            (selected.location != ExecutionLocation::Computer).then(|| selected.name.clone());
        let prompt = self.text(cx).trim().to_owned();
        let photos = self.photos.clone();
        let mut request = NewSessionRequest {
            project_id: self.project_id.clone(),
            prompt,
            runtime: self.runtime.clone(),
            base_branch: if self.is_scratch {
                None
            } else {
                self.base_branch.clone()
            },
            use_worktree: !self.is_scratch && self.use_worktree,
            execution_location: selected.location,
            references: self.references.clone(),
            images: Vec::new(),
        };
        let cloud = self.cloud.clone();
        let needs_profile = !self.default_known && !self.user_chose_runtime;
        self.is_sending = true;
        cx.notify();
        let services = self.services.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                if needs_profile {
                    request.runtime = services.composer.default_runtime().await?;
                }
                services
                    .composer
                    .check_location(request.execution_location, cloud.as_ref())
                    .await?;
                for photo in &photos {
                    let image = services
                        .composer
                        .upload_image(
                            &photo.name,
                            photo.image_type.mime(),
                            photo.image.bytes().to_vec(),
                        )
                        .await?;
                    request.images.push(image);
                }
                let runtime = request.runtime.clone();
                let session = services.sessions.start_session(request).await?;
                Ok(StartedSession {
                    id: session.id,
                    runtime,
                    location,
                })
            }
            .await;
            this.update(cx, |this, cx| {
                this.is_sending = false;
                if result.is_ok() {
                    this.references.clear();
                    this.photos.clear();
                    this.last_text.clear();
                    this.input.update(cx, |input, cx| input.set_content("", cx));
                }
                cx.notify();
            })
            .ok();
            result
        })
    }
}

/// `@` at a word start opens the context picker, `/` opens Skills.
pub fn typed_trigger(old: &str, new: &str) -> Option<ContextLevel> {
    let typed = new.strip_prefix(old)?;
    let level = match typed {
        "@" => ContextLevel::Root,
        "/" => ContextLevel::Skills,
        _ => return None,
    };
    old.chars()
        .last()
        .is_none_or(char::is_whitespace)
        .then_some(level)
}

/// What a session's conversation puts into the composer (ComposerView's
/// `header` and `trailing`).
#[derive(Default)]
pub struct ComposerParts {
    /// Inside the card above the editor: the cleaned-workspace notice and the queue.
    pub header: Vec<AnyElement>,
    /// In place of Send: Send, Add to queue, Stop.
    pub trailing: Option<AnyElement>,
}

/// Builds the host's parts each time the composer is drawn.
pub type ComposerHost = Box<dyn Fn(&mut Window, &mut App) -> ComposerParts>;

/// What Send does once dictated words are in.
type OnSend = Rc<dyn Fn(&mut Window, &mut App)>;

/// The composer card, and in a launcher's git project the execution tray above it.
pub struct ComposerView {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
    on_send: OnSend,
    host: Option<ComposerHost>,
    dictation: Entity<Dictation>,
}

impl ComposerView {
    pub fn new(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        on_send: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        if let Some(workspace) = workspace.upgrade() {
            let connection = workspace.read(cx).connection.clone();
            cx.observe(&connection, |this: &mut Self, connection, cx| {
                if connection.read(cx).is_connected() {
                    this.model.update(cx, |model, cx| model.reload_hosts(cx));
                }
                cx.notify();
            })
            .detach();
        }
        cx.subscribe_in(
            &model,
            window,
            |this, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::OpenPicker(level) => {
                    let view = ContextPicker::view(
                        this.model.clone(),
                        this.workspace.clone(),
                        *level,
                        window,
                        cx,
                    );
                    this.present(view, true, cx);
                }
                ComposerEvent::UploadFailed(message) => {
                    let message = message.clone();
                    this.workspace
                        .update(cx, |w, cx| w.toast(message, None, cx))
                        .ok();
                }
            },
        )
        .detach();
        // Registered for dictation while on screen; leaving ends its recording.
        let dictation = Dictation::shared(cx);
        cx.observe(&dictation, |_, _, cx| cx.notify()).detach();
        // The microphone shows once the phone's languages are known.
        dictation.update(cx, |d, cx| d.load(cx)).detach();
        let target = model.read(cx).dictation_target();
        dictation.update(cx, |d, _| d.composer_appeared(&target));
        cx.on_release(move |this: &mut Self, cx| {
            this.dictation
                .update(cx, |d, cx| d.composer_left(&target, cx))
                .detach();
        })
        .detach();
        Self {
            model,
            workspace,
            on_send: Rc::new(on_send),
            host: None,
            dictation,
        }
    }

    /// A session's composer: the host's parts, no tray.
    pub fn with_host(mut self, host: ComposerHost) -> Self {
        self.host = Some(host);
        self
    }

    fn present(&self, view: AnyView, tall: bool, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            let sheets = workspace.read(cx).shell.sheets.clone();
            sheets.update(cx, |sheets, cx| sheets.present(view, tall, cx));
        }
    }

    /// The desktop does not answer, so nothing can be sent to it.
    fn is_offline(&self, cx: &App) -> bool {
        self.workspace
            .upgrade()
            .is_some_and(|w| !w.read(cx).connection.read(cx).is_connected())
    }

    /// Words being dictated into this composer can be sent before they are in the draft.
    fn dictating_words(&self, cx: &App) -> bool {
        let target = self.model.read(cx).dictation_target();
        let dictation = self.dictation.read(cx);
        dictation.phase().target() == Some(target.as_ref()) && !dictation.live_text().is_empty()
    }

    fn location_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let rows = model.locations();
        if rows.len() == 1 {
            return None;
        }
        let current = model.selected_location(&rows);
        let project = self
            .workspace
            .upgrade()?
            .read(cx)
            .project_name(&model.project_id);
        let p = cx.palette().clone();
        let chip = |id: &'static str, glyph: AnyElement, name: String| {
            div()
                .id(id)
                .min_w_0()
                .min_h(px(44.))
                .flex()
                .items_center()
                .child(
                    div()
                        .h(px(34.))
                        .max_w_full()
                        .px(px(12.))
                        .rounded(px(17.))
                        .bg(p.muted)
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(glyph)
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_style(TextStyle::new(14.))
                                .text_color(p.fg)
                                .child(name),
                        ),
                )
                .active(|s| s.opacity(0.6))
        };
        let location = chip(
            "work-in",
            super::pickers::location_icon(current.location, 16., p.t300),
            current.name.clone(),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            let view = LocationSheet::view(this.model.clone(), this.workspace.clone(), cx);
            this.present(view, false, cx);
        }));
        Some(
            div()
                .mx(px(6.))
                .flex()
                .gap(px(8.))
                .when_some(project, |row, project| {
                    row.child(
                        chip(
                            "work-project",
                            icon("folder", 16., p.t300).into_any_element(),
                            project,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let view = super::launcher::ProjectSwitcher::view(
                                this.workspace.clone(),
                                this.model.read(cx).project_id.clone(),
                                window,
                                cx,
                            );
                            this.present(view, false, cx);
                        })),
                    )
                })
                .child(location)
                .into_any_element(),
        )
    }

    /// execution-options-controls.tsx `NewSessionExecutionControls`: the
    /// chips on the tray, its lower edge tucked behind the card.
    fn tray(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let model = self.model.read(cx);
        let branch = model.base_branch_label();
        let checkout = CheckoutMode::from_worktree(model.use_worktree);
        let mut fill = p.muted;
        fill.a = 0.6;
        div()
            .mx(px(12.))
            .px(px(10.))
            .pb(px(16.))
            .rounded_t(px(20.))
            .bg(fill)
            .flex()
            .flex_row()
            .gap(px(12.))
            .child(
                tray_chip("tray-branch", "git-branch", Some(branch), cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        let view =
                            BranchSheet::view(this.model.clone(), this.workspace.clone(), cx);
                        this.present(view, false, cx);
                    },
                )),
            )
            .child(
                tray_chip(
                    "tray-checkout",
                    checkout_icon(checkout),
                    Some(checkout.label().into()),
                    cx,
                )
                .flex_none()
                .on_click(cx.listener(|this, _, _, cx| {
                    let view = CheckoutSheet::view(this.model.clone(), this.workspace.clone(), cx);
                    this.present(view, false, cx);
                })),
            )
    }

    /// The reference pills, and on a launcher the photos waiting to be sent.
    fn pills(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let model = self.model.read(cx);
        let references: Vec<(String, String, bool)> = model
            .references
            .iter()
            .map(|r| (r.key(), r.label.clone(), r.kind == ReferenceKind::Skill))
            .collect();
        let photos: Vec<(u64, String)> = match model.photo_intake {
            PhotoIntake::Pill => model
                .photos
                .iter()
                .map(|p| (p.id, p.name.clone()))
                .collect(),
            PhotoIntake::Upload => Vec::new(),
        };
        let mut pills: Vec<AnyElement> = references
            .into_iter()
            .enumerate()
            .map(|(index, (key, label, skill))| {
                pill(
                    ElementId::Name(format!("pill-{index}").into()),
                    label,
                    skill,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let key = key.clone();
                    this.model.update(cx, |m, cx| m.detach_reference(&key, cx));
                }))
                .into_any_element()
            })
            .collect();
        pills.extend(photos.into_iter().map(|(id, name)| {
            pill(
                ElementId::Name(format!("photo-pill-{id}").into()),
                name,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.model.update(cx, |m, cx| m.remove_photo(id, cx));
            }))
            .into_any_element()
        }));
        pills
    }

    /// `.ups` (image-upload-preview-list.tsx): picked photos with their upload state.
    fn upload_tiles(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        if model.photo_intake != PhotoIntake::Upload || model.photos.is_empty() {
            return None;
        }
        let photos = model.photos.clone();
        let tiles: Vec<AnyElement> = photos
            .into_iter()
            .map(|photo| upload_tile(photo, cx))
            .collect();
        Some(
            div()
                .id("upload-tiles")
                .mt(px(-2.))
                .overflow_x_scroll()
                .child(div().flex().flex_row().gap(px(8.)).children(tiles))
                .into_any_element(),
        )
    }

    /// Context, the model and the microphone; the recorder takes their place while dictating.
    fn controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        let model = self.model.read(cx);
        let target = model.dictation_target();
        let runtime = model.runtime.clone();
        let disabled = model.locks.picker_disabled();
        if self.dictation.read(cx).phase().target() == Some(target.as_ref()) {
            return vec![div()
                .flex_1()
                .child(dictation_ui::dictation_recorder(&self.dictation, cx))
                .into_any_element()];
        }
        let weak = self.model.downgrade();
        let deliver: DeliverWords = Rc::new(move |words, cx| {
            weak.update(cx, |m, cx| m.insert_dictated(&words, cx)).ok();
        });
        // The model's name keeps its width: a short row first drops what
        // follows the name (`ui::fits`).
        let mut controls = vec![
            round_target("composer-context")
                .child(
                    div()
                        .size(px(ROUND))
                        .rounded(px(ROUND / 2.))
                        .bg(p.muted)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("plus", 18., p.t200)),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let view = ContextSheet::view(this.model.clone(), this.workspace.clone(), cx);
                    this.present(view, false, cx);
                }))
                .into_any_element(),
            crate::ui::fits::first_that_fits(
                self.model_button("composer-model", &runtime, true, disabled, cx),
                self.model_button("composer-model-compact", &runtime, false, disabled, cx),
            )
            .into_any_element(),
            div().flex_1().into_any_element(),
        ];
        controls.extend(
            dictation_ui::dictation_button(&self.dictation, target, deliver, cx)
                .map(|button| div().flex_none().child(button).into_any_element()),
        );
        controls
    }

    fn send_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let sending = model.is_sending;
        let can_send =
            !self.is_offline(cx) && (model.can_send(cx) || (!sending && self.dictating_words(cx)));
        let face = if sending {
            RoundButton::Busy
        } else if can_send {
            RoundButton::Solid("arrow-up-sw3")
        } else {
            RoundButton::Disabled("arrow-up-sw3")
        };
        round_button("composer-send", face, cx)
            .when(can_send, |b| {
                b.on_click(cx.listener(|this, _, window, cx| {
                    let settle = ComposerModel::settle_dictation(&this.model, cx);
                    let send = this.on_send.clone();
                    let handle = window.window_handle();
                    cx.spawn(async move |_, cx| {
                        if settle.await {
                            handle.update(cx, |_, window, cx| send(window, cx)).ok();
                        }
                    })
                    .detach();
                }))
            })
            .into_any_element()
    }

    fn card(
        &self,
        parts: ComposerParts,
        over_tray: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let model = self.model.read(cx);
        let input = model.input.clone();
        let focus = input.read(cx).focus_handle();
        let target = model.dictation_target();
        let pills = self.pills(cx);
        let tiles = self.upload_tiles(cx);
        let ComposerParts { header, trailing } = parts;
        let controls = self.controls(cx);
        let trailing = trailing.unwrap_or_else(|| self.send_button(cx));
        glass(div(), cx)
            // The tray behind the card must not show through it.
            .when(over_tray, |card| card.bg(p.bg))
            .id("composer-card")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(8.))
            .pt(px(12.))
            .pb(px(8.))
            .rounded(px(24.))
            .children(header)
            .children(tiles)
            .when(!pills.is_empty(), |card| {
                card.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(pills),
                )
            })
            .child({
                let press_input = input.clone();
                div()
                    .id("composer-editor")
                    .flex_none()
                    .relative()
                    .px(px(8.))
                    .min_h(px(24.))
                    .text_style(COMPOSER_TEXT)
                    .text_color(p.fg)
                    .child(crate::ui::long_press::long_press_target(
                        move |window, cx| {
                            press_input.update(cx, |area, cx| area.open_edit_menu(window, cx));
                        },
                    ))
                    .child(input)
                    .on_click(move |_, window, cx| {
                        window.focus(&focus, cx);
                        window.request_virtual_keyboard();
                    })
            })
            .children(dictation_ui::dictation_live_words(
                &self.dictation,
                &target,
                cx,
            ))
            .children(dictation_ui::dictation_notice(&self.dictation, &target, cx))
            .child(
                div()
                    // The buttons' circles, not their larger targets, meet
                    // the card's padding.
                    .flex_none()
                    .h(px(ROUND))
                    .mx(px((ROUND - ROUND_TARGET) / 2.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(controls)
                    .child(div().flex_none().child(trailing)),
            )
    }

    /// The agent's mark and the model's name, with `details` also the effort
    /// and the chevron. While a turn runs the model cannot change: only the
    /// text fades.
    fn model_button(
        &self,
        id: &'static str,
        runtime: &RuntimeChoice,
        details: bool,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(ROUND_TARGET))
            .px(px(4.))
            .whitespace_nowrap()
            .text_style(TextStyle::new(13.5))
            .text_color(if disabled { p.t300 } else { p.t200 })
            .child(glyphs::agent_logo(&runtime.agent, 15., p.t300))
            .child(runtime.pill_label())
            .when(details, |button| {
                button
                    .children(
                        runtime
                            .pill_secondary()
                            .map(|effort| div().text_color(p.t400).child(effort)),
                    )
                    .when(!disabled, |button| {
                        button.child(icon("chevron-down", 13., p.t400))
                    })
            })
            .when(!disabled, |button| {
                button
                    .active(|s| s.opacity(0.6))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let view = ModelSheet::view(this.model.clone(), this.workspace.clone(), cx);
                        this.present(view, false, cx);
                    }))
            })
    }
}

/// What a round button at the composer's end shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundButton {
    /// Its glyph on the primary colour.
    Solid(&'static str),
    Disabled(&'static str),
    /// A page-coloured square on the text colour.
    Stop,
    /// It was pressed, and the desktop has not answered.
    Busy,
}

/// A target a little larger than the round button it centres.
fn round_target(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(ROUND_TARGET))
        .flex()
        .items_center()
        .justify_center()
}

pub fn round_button(id: &'static str, face: RoundButton, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    let enabled = matches!(face, RoundButton::Solid(_));
    let (fill, face) = match face {
        RoundButton::Solid(glyph) => (
            p.primary,
            icon(glyph, 18., p.primary_foreground).into_any_element(),
        ),
        RoundButton::Disabled(glyph) => (p.grabber, icon(glyph, 18., p.bg).into_any_element()),
        RoundButton::Stop => (
            p.fg,
            div()
                .size(px(10.))
                .rounded(px(2.))
                .bg(p.bg)
                .into_any_element(),
        ),
        RoundButton::Busy => (
            p.grabber,
            fluid_ui::spinner::spinner(p.bg, 16.).into_any_element(),
        ),
    };
    use gpui::AnimationExt;
    let circle = div()
        .size(px(ROUND))
        .rounded_full()
        .bg(fill)
        .flex()
        .items_center()
        .justify_center()
        .child(face);
    let target = round_target(id);
    if !enabled {
        return target.child(circle);
    }
    // Keep the hit region fixed while the visible circle presses inward.
    target.group(id).child(
        circle
            .id("send-face")
            .group_active(id, |style| style.size(px(ROUND - 4.)).opacity(0.78))
            .with_animation(
                "send-ready",
                gpui::Animation::new(std::time::Duration::from_millis(125)),
                |face, t| {
                    let remaining = (1. - t).powi(3);
                    face.size(px(ROUND - 3. * remaining))
                        .opacity(1. - 0.35 * remaining)
                },
            ),
    )
}

/// The launch options' draft went into the first composer shown.
struct LaunchDraftApplied;

impl gpui::Global for LaunchDraftApplied {}

/// `-ChroDraft` and `-ChroAttach`: the first composer shown holds that text
/// and those images, as if typed and picked (screenshot comparison).
fn apply_launch_draft(model: &Entity<ComposerModel>, cx: &mut App) {
    if cx.has_global::<LaunchDraftApplied>() {
        return;
    }
    cx.set_global(LaunchDraftApplied);
    let options = crate::launch::LaunchOptions::current();
    let photos: Vec<PickedPhoto> = options
        .attach
        .iter()
        .filter_map(|path| std::fs::read(path).ok())
        .enumerate()
        .filter_map(|(index, data)| crate::bridge::photos::prepared(index, data, None, |_| None))
        .collect();
    model.update(cx, |model, cx| {
        if let Some(draft) = options.draft {
            let input = model.input.clone();
            input.update(cx, |input, cx| input.set_content(draft, cx));
        }
        if !photos.is_empty() {
            model.attach_photos(photos, cx);
        }
    });
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        apply_launch_draft(&self.model, cx);
        let model = self.model.read(cx);
        let shows_tray = self.host.is_none() && !model.is_scratch && model.is_repository;
        let parts = match &self.host {
            Some(host) => host(window, cx),
            None => ComposerParts::default(),
        };
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .w_full()
            .flex()
            .flex_col()
            .px(px(10.))
            .pt(px(8.))
            .pb(px(8.))
            .when(self.host.is_none(), |column| {
                column.children(self.location_chip(cx))
            })
            .when(shows_tray, |column| column.child(self.tray(cx)))
            .child(
                div()
                    .when(shows_tray, |card| card.mt(px(-16.)))
                    .child(self.card(parts, shows_tray, cx)),
            )
            .when(self.is_offline(cx), |column| {
                column.child(
                    div()
                        .debug_selector(|| "composer-offline".into())
                        .pt(px(6.))
                        .text_center()
                        .text_style(TextStyle::new(12.))
                        .text_color(cx.palette().t400)
                        .child("You can send when Chro reconnects"),
                )
            })
    }
}

/// A removable pill: blue for context and photos, green for skills.
fn pill(id: ElementId, label: String, skill: bool) -> gpui::Stateful<gpui::Div> {
    let (fg, bg) = if skill {
        (0x047857, 0xECFDF5)
    } else {
        (0x2563EB, 0xEFF6FF)
    };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(4.))
        .rounded(px(4.))
        .bg(rgb(bg))
        .text_style(TextStyle::new(13.5))
        .text_color(rgb(fg))
        .child(div().whitespace_nowrap().child(label))
        .child(icon("x", 12., rgb(fg).into()))
}

/// One picked photo: its picture, its name, and how its upload went.
fn upload_tile(photo: ComposerPhoto, cx: &mut Context<ComposerView>) -> AnyElement {
    let p = cx.palette().clone();
    let id = photo.id;
    let mut veil = p.bg;
    veil.a = 0.5;
    let mut chip = p.bg;
    chip.a = 0.7;
    let mut edge = p.border;
    edge.a = 0.5;
    let status: Option<AnyElement> = match &photo.state {
        PhotoState::Uploading => Some(
            div()
                .text_style(TextStyle::new(11.))
                .text_color(p.t300)
                .child("Uploading...")
                .into_any_element(),
        ),
        PhotoState::Failed(message) => Some(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .text_style(TextStyle::new(11.))
                        .text_color(p.destructive)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(3.))
                                .child(icon("circle-alert", 12., p.destructive))
                                .child("Upload failed"),
                        )
                        .child(div().line_clamp(2).child(message.clone())),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("upload-retry-{id}").into()))
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .px(px(8.))
                                .min_h(px(30.))
                                .flex()
                                .items_center()
                                .bg(p.muted)
                                .text_style(TextStyle::new(11.))
                                .text_color(p.t200)
                                .child("Retry"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.retry_photo(id, cx));
                        })),
                )
                .into_any_element(),
        ),
        PhotoState::Attached | PhotoState::Uploaded(_) => None,
    };
    div()
        .id(ElementId::Name(format!("upload-{id}").into()))
        .w(px(112.))
        .flex_none()
        .flex()
        .flex_col()
        .bg(p.bg)
        .rounded(px(4.))
        .overflow_hidden()
        .border_1()
        .border_color(edge)
        .child(
            div()
                .relative()
                .w(px(112.))
                .h(px(80.))
                .overflow_hidden()
                .bg(p.bg80)
                .child(
                    img(photo.image.clone())
                        .w(px(112.))
                        .h(px(80.))
                        .object_fit(ObjectFit::Cover),
                )
                .when(photo.state == PhotoState::Uploading, |picture| {
                    picture.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(veil)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(fluid_ui::spinner::spinner(p.primary, 16.)),
                    )
                })
                .child(
                    div()
                        .id(ElementId::Name(format!("upload-remove-{id}").into()))
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(px(44.))
                        .flex()
                        .justify_end()
                        .p(px(4.))
                        .child(
                            div()
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(chip)
                                .child(icon("x", 12., p.t300)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.remove_photo(id, cx));
                        })),
                ),
        )
        .child(
            div()
                .px(px(8.))
                .pt(px(4.))
                .pb(px(6.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_style(TextStyle::new(10.5).weight(500.))
                        .text_color(p.fg)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(photo.name.clone()),
                )
                .children(status),
        )
        .into_any_element()
}

pub fn checkout_icon(mode: CheckoutMode) -> &'static str {
    match mode {
        CheckoutMode::Worktree => "git-fork",
        CheckoutMode::CurrentCheckout => "folder",
    }
}

/// A chip's glyph and value directly on the tray: no outline, no chevron.
fn tray_chip(
    id: &'static str,
    name: &'static str,
    text: Option<String>,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(id)
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_w(px(44.))
        .min_h(px(44.))
        .px(px(12.))
        .rounded(px(22.))
        .text_color(p.fg)
        .active(|s| s.bg(p.pressed))
        .child(icon(name, 16., p.fg))
        .when_some(text, |chip, text| {
            chip.child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_style(TextStyle::new(14.))
                    .child(text),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Client;
    use gpui::TestAppContext;
    use mobile_link::client::testing::FakeDesk;

    #[gpui::test]
    fn the_launcher_sends_the_checked_location_and_ignores_disabled_rows(cx: &mut TestAppContext) {
        use crate::services::flags::FeatureFlags;
        use crate::services::ui_state::tests::{reply, router};
        use crate::store::MemoryDefaults;
        use mobile_link::client::testing::default_answer;
        use serde_json::json;
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        cx.update(crate::theme::Theme::install_for_tests);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = rt.enter();
        let desk = FakeDesk::new();
        const HOST: &str = "33333333-3333-4333-8333-333333333333";
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/cloud/status")) => reply(r, 200, json!({"configured": true, "signed_in": true})),
            Some(("GET", "/rpc/remote-hosts")) => reply(r, 200, json!([
                {"id":HOST,"name":"dev-ubuntu","base_url":"dev","enabled":true,"status":"connected"},
                {"id":"44444444-4444-4444-8444-444444444444","name":"build-box","base_url":"build","enabled":true,"status":"offline"}
            ])),
            Some(("POST", "/v1/sessions")) => reply(r, 200, json!({
                "ok": true, "result": {"session": {
                    "id": "11111111-1111-1111-1111-111111111111", "title": "Hello",
                    "project": {"id": "22222222-2222-2222-2222-222222222222", "name": "Acme", "path": "/web-app"},
                    "state": "idle", "status": "pending", "queue": [], "children": [],
                    "created_at": "2026-12-04T00:00:00Z", "updated_at": "2026-12-04T00:00:00Z"
                }}, "meta": {"runtime_id": null, "contract_rev": "x"}
            })),
            Some(("POST", path)) if path.ends_with("/messages") => reply(r, 200, json!({})),
            _ => default_answer(r),
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, rt.handle().clone());
        let cloud = CloudAccess::new(
            client.clone(),
            FeatureFlags::new(Arc::new(MemoryDefaults::default())),
        );
        futures::executor::block_on(cloud.refresh());
        let services = WorkspaceServices::new(client);
        let model = cx.new(|cx| ComposerModel::new("p1".into(), false, services, cx));
        model.update(cx, |m, cx| {
            m.follow_cloud(cloud, cx);
            m.pick_runtime(AgentKind("GEMINI".into()), cx);
            m.pick_location(ExecutionLocation::Cloud, cx);
            assert_eq!(m.location, ExecutionLocation::Computer);
            m.pick_runtime(AgentKind::claude_code(), cx);
            m.reload_hosts(cx);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let settle = |cx: &mut TestAppContext| {
            while model.read_with(cx, |m, _| m.hosts.len() != 2 || m.is_sending) {
                assert!(Instant::now() < deadline);
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        settle(cx);
        for target in [
            ExecutionLocation::Cloud,
            ExecutionLocation::RemoteHost(HOST.parse().unwrap()),
        ] {
            model.update(cx, |m, cx| {
                m.pick_location(target, cx);
                m.pick_location(m.locations()[3].location, cx);
                assert_eq!(m.location, target);
                m.input.update(cx, |i, cx| i.set_content("Hello", cx));
                m.send(cx).detach();
            });
            settle(cx);
            let sent = desk
                .received("request")
                .into_iter()
                .rfind(|r| r.params["path"].as_str().unwrap().ends_with("/messages"))
                .unwrap();
            assert_eq!(
                sent.params["body"]["execution_location"],
                target.to_string()
            );
        }
    }

    #[gpui::test]
    fn sends_the_late_profile_while_the_catalogue_is_still_pending(cx: &mut TestAppContext) {
        use crate::services::ui_state::tests::{reply, router};
        use mobile_link::client::testing::default_answer;
        use serde_json::json;
        use std::time::{Duration, Instant};

        cx.executor().allow_parking();
        cx.update(crate::theme::Theme::install_for_tests);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = rt.enter();
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/executor/profile")) => reply(r, 200, json!({
                "profile": {"executor": "ANTIGRAVITY", "model": "gemini-4-neon-high"}
            })),
            Some(("GET", "/rpc/executor/antigravity/models")) => Vec::new(),
            Some(("POST", "/v1/sessions")) => reply(r, 200, json!({
                "ok": true, "result": {"session": {
                    "id": "11111111-1111-1111-1111-111111111111", "title": "Hello",
                    "project": {"id": "22222222-2222-2222-2222-222222222222", "name": "Acme", "path": "/web-app"},
                    "state": "idle", "status": "pending", "queue": [], "children": [],
                    "created_at": "2026-12-04T00:00:00Z", "updated_at": "2026-12-04T00:00:00Z"
                }}, "meta": {"runtime_id": null, "contract_rev": "x"}
            })),
            Some(("POST", path)) if path.ends_with("/messages") => reply(r, 200, json!({})),
            _ => default_answer(r),
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let services = WorkspaceServices::new(Client::new(link, rt.handle().clone()));
        services
            .sessions
            .set_profile_agent(AgentKind::claude_code());
        let model = cx.new(|cx| ComposerModel::new("p1".into(), true, services.clone(), cx));
        model.update(cx, |m, cx| {
            m.load(cx);
            m.input.update(cx, |i, cx| i.set_content("Hello", cx));
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while model.read_with(cx, |m, _| m.runtime.agent.raw() != "ANTIGRAVITY") {
            assert!(Instant::now() < deadline, "profile waited for models");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        model.update(cx, |m, cx| m.send(cx)).detach();
        while model.read_with(cx, |m, _| m.is_sending) {
            assert!(Instant::now() < deadline, "send waited for models");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        let requests = desk.received("request");
        assert!(requests
            .iter()
            .any(|r| r.params["path"] == "/rpc/executor/antigravity/models"));
        let sent = requests
            .iter()
            .find(|r| r.params["path"].as_str().unwrap().ends_with("/messages"))
            .unwrap();
        assert_eq!(
            sent.params["body"]["executor_profile_id"],
            json!({
                "executor": "ANTIGRAVITY", "model": "gemini-4-neon-high"
            })
        );
        assert_eq!(
            services.sessions.snapshot().sessions[0].agent.raw(),
            "ANTIGRAVITY"
        );
    }

    #[gpui::test]
    fn typing_before_models_arrive_and_reloading_a_manual_default(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _entered = rt.enter();
        let desk = FakeDesk::new();
        let services = WorkspaceServices::new(Client::new(
            desk.link(&desk.offer().device_token),
            rt.handle().clone(),
        ));
        let agy = AgentKind("ANTIGRAVITY".into());
        services.sessions.set_profile_agent(agy.clone());
        let model = cx.new(|cx| ComposerModel::new("p1".into(), true, services.clone(), cx));
        model.update(cx, |m, cx| {
            assert_eq!(m.runtime.agent, agy);
            m.load(cx);
            m.input.update(cx, |i, cx| i.set_content("Hello", cx));
            assert!(!m.user_chose_runtime);
            let message = m.message(false, None, cx);
            let sent =
                futures::executor::block_on(services.composer.payload("p1", &message)).unwrap();
            assert_eq!(
                sent.body.executor_profile_id.unwrap()["executor"],
                "ANTIGRAVITY"
            );
            m.apply_default(RuntimeChoice::new(AgentKind::claude_code()), cx);
            assert_eq!(m.runtime.agent, AgentKind::claude_code());
            m.apply_default(RuntimeChoice::new(agy.clone()), cx);
            assert_eq!(m.runtime.agent, agy);
        });
        services
            .sessions
            .set_profile_agent(AgentKind::claude_code());
        let manual = cx.new(|cx| ComposerModel::new("p2".into(), true, services, cx));
        manual.update(cx, |m, cx| {
            m.load(cx);
            m.pick_runtime(agy.clone(), cx);
            m.pick_default(cx);
            m.load(cx);
            m.apply_default(RuntimeChoice::new(AgentKind::claude_code()), cx);
            assert_eq!(m.runtime, RuntimeChoice::new(agy));
        });
    }

    #[gpui::test]
    fn dictated_words_go_in_at_the_caret_and_a_refused_draft_comes_back_first(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::theme::Theme::install_for_tests);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let client = Client::new(
            desk.link(&desk.offer().device_token),
            runtime.handle().clone(),
        );
        let services = WorkspaceServices::new(client);
        let model = cx.new(|cx| ComposerModel::for_session("p1".into(), false, services, cx));
        model.update(cx, |model, cx| {
            assert_eq!(model.photo_intake, PhotoIntake::Upload);
            let input = model.input.clone();
            input.update(cx, |input, cx| {
                input.set_content_and_caret("Fix  please", 4, cx)
            });
            model.insert_dictated("the build", cx);
            assert_eq!(model.text(cx), "Fix the build please");
            assert_eq!(model.input.read(cx).selected_range(), 13..13);
            model.insert_dictated("now", cx);
            assert_eq!(model.text(cx), "Fix the build now please");

            model.attach(
                ComposerReference {
                    kind: ReferenceKind::File,
                    label: "@a.rs".into(),
                    target: "src/a.rs".into(),
                },
                cx,
            );
            let draft = model.take_draft(cx);
            assert!(model.is_empty(cx));
            let input = model.input.clone();
            input.update(cx, |input, cx| input.set_content("and the docs", cx));
            model.restore_draft(draft, cx);
            assert_eq!(model.text(cx), "Fix the build now please\nand the docs");
            assert_eq!(model.references.len(), 1);
        });
    }

    #[test]
    fn a_typed_trigger_at_a_word_start_opens_its_picker() {
        assert!(matches!(typed_trigger("", "@"), Some(ContextLevel::Root)));
        assert!(matches!(
            typed_trigger("fix ", "fix /"),
            Some(ContextLevel::Skills)
        ));
        assert!(typed_trigger("a@b", "a@b@").is_none());
        assert!(typed_trigger("mail", "mail@").is_none());
        assert!(typed_trigger("", "@@").is_none());
        assert!(typed_trigger("abc", "ab").is_none());
    }
}
