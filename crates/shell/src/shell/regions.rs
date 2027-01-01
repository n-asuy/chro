//! Stable view ownership separates local input from shared model commands.
use super::*;

mod feed;

pub(super) trait RegionModel: Sized + 'static {
    fn surface_store(&mut self) -> &mut SurfaceStore;
    fn region_failed(
        &mut self,
        payload: Box<dyn std::any::Any + Send>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        std::panic::resume_unwind(payload)
    }
}
impl RegionModel for ChroShell {
    fn surface_store(&mut self) -> &mut SurfaceStore {
        &mut self.surfaces
    }
    fn region_failed(
        &mut self,
        payload: Box<dyn std::any::Any + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.render_panic(payload, window, cx);
        let model = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = model.update(cx, |_, cx| cx.notify());
        });
        view
    }
}

type Draw<M> = Rc<dyn Fn(&mut M, &mut Window, &mut Context<M>) -> AnyElement>;

pub(super) struct RegionView<M: RegionModel> {
    model: gpui::WeakEntity<M>,
    surfaces: SurfaceStore,
    document: crate::document_selection::SharedDocumentSelection,
    draw: Draw<M>,
    renders: u64,
    model_notifications: u64,
    dirty: Rc<Cell<bool>>,
    height: Rc<Cell<Option<Pixels>>>,
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    intrinsic: bool,
    cached: bool,
    _subscriptions: Vec<Subscription>,
    bounds_subscription: Option<Subscription>,
}
impl<M: RegionModel> RegionView<M> {
    /// Something the region shows changed: draw it again.
    fn data_changed(&mut self, cx: &mut Context<Self>) {
        self.model_notifications += 1;
        self.dirty.set(true);
        cx.notify();
    }

    fn new(model: &Entity<M>, draw: Draw<M>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let dirty = Rc::new(Cell::new(true));
            let model_dirty = dirty.clone();
            let own_dirty = dirty.clone();
            let subscriptions = vec![
                cx.observe(model, move |view: &mut Self, _, cx| {
                    view.model_notifications += 1;
                    model_dirty.set(true);
                    cx.notify();
                }),
                cx.observe_self(move |_, _| own_dirty.set(true)),
            ];
            Self {
                model: model.downgrade(),
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                document: Rc::default(),
                draw,
                renders: 0,
                model_notifications: 0,
                dirty,
                height: Rc::new(Cell::new(None)),
                bounds: Rc::new(Cell::new(None)),
                intrinsic: false,
                cached: true,
                _subscriptions: subscriptions,
                bounds_subscription: None,
            }
        })
    }
}
impl RegionView<ChroShell> {
    /// Redraws the region `key` whenever `store` publishes a change that
    /// `shows` says the region shows.
    fn follow<S: gpui::EventEmitter<E>, E: 'static>(
        &mut self,
        store: &Entity<S>,
        key: Region,
        shows: fn(&ChroShell, Region, &E, &App) -> bool,
        cx: &mut Context<Self>,
    ) {
        self._subscriptions
            .push(cx.subscribe(store, move |view, _, change: &E, cx| {
                let shown = view
                    .model
                    .upgrade()
                    .is_some_and(|shell| shows(shell.read(cx), key, change, cx));
                if shown {
                    view.data_changed(cx);
                }
            }));
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct RegionInvalidation {
    pub all: bool,
    pub regions: HashSet<Region>,
}
impl RegionInvalidation {
    pub fn transcripts(tabs: impl IntoIterator<Item = TabId>) -> Self {
        Self {
            all: false,
            regions: tabs.into_iter().map(Region::Transcript).collect(),
        }
    }
}
impl gpui::EventEmitter<RegionInvalidation> for ChroShell {}
impl<M: RegionModel + gpui::EventEmitter<RegionInvalidation>> RegionView<M> {
    fn new_scoped(model: &Entity<M>, key: Region, draw: Draw<M>, cx: &mut App) -> Entity<Self> {
        let view = Self::new(model, draw, cx);
        view.update(cx, |view, cx| {
            // Shared model notifications are reserved for legacy structural
            // commands. Feeds publish explicit typed region invalidations.
            drop(view._subscriptions.remove(0));
            view._subscriptions.push(cx.subscribe(
                model,
                move |view, _, change: &RegionInvalidation, cx| {
                    if change.all || change.regions.contains(&key) {
                        view.data_changed(cx);
                    }
                },
            ));
        });
        view
    }
}

/// Explicit model publication is distinct from ancestor traversal on input.
pub(super) struct RootWork {
    pub preparations: u64,
    pub accessibility_publications: u64,
    dirty: bool,
    data_revision: u64,
    accessibility_key: Option<AccessibilityInputs>,
    window_inputs: Option<(gpui::Size<Pixels>, u32)>,
}
#[derive(PartialEq)]
struct AccessibilityInputs {
    data_revision: u64,
    focused: Option<FocusHandle>,
    bounds: gpui::Size<Pixels>,
    scale: u32,
    geometry: u64,
}
impl Default for RootWork {
    fn default() -> Self {
        Self {
            preparations: 0,
            accessibility_publications: 0,
            dirty: true,
            data_revision: 0,
            accessibility_key: None,
            window_inputs: None,
        }
    }
}
impl RootWork {
    pub fn changed(&mut self) {
        self.dirty = true;
        self.data_revision = self.data_revision.wrapping_add(1);
    }
    pub fn sync_window_inputs(&mut self, bounds: gpui::Size<Pixels>, scale: f32) {
        let inputs = (bounds, scale.to_bits());
        if self.window_inputs != Some(inputs) {
            self.window_inputs = Some(inputs);
            self.changed();
        }
    }
    pub fn take_prepare(&mut self) -> bool {
        let dirty = std::mem::take(&mut self.dirty);
        self.preparations += u64::from(dirty);
        dirty
    }
    pub fn accessibility_due(
        &mut self,
        focused: Option<FocusHandle>,
        bounds: gpui::Size<Pixels>,
        scale: f32,
        geometry: u64,
    ) -> bool {
        let key = AccessibilityInputs {
            data_revision: self.data_revision,
            focused,
            bounds,
            scale: scale.to_bits(),
            geometry,
        };
        if self.accessibility_key.as_ref() == Some(&key) {
            return false;
        }
        self.accessibility_key = Some(key);
        self.accessibility_publications += 1;
        true
    }
}

impl<M: RegionModel> Render for RegionView<M> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.dirty.set(false);
        let draw = self.draw.clone();
        let surfaces = self.surfaces.clone();
        let document = self.document.clone();
        document.borrow_mut().begin_frame();
        surfaces.begin_frame();
        let content = self
            .model
            .update(cx, |model, cx| {
                let previous = std::mem::replace(model.surface_store(), surfaces.clone());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _document_scope = DocumentScope::enter(document.clone());
                    draw(model, window, cx)
                }));
                *model.surface_store() = previous;
                match result {
                    Ok(content) => content,
                    Err(payload) => model.region_failed(payload, window, cx),
                }
            })
            .unwrap_or_else(|_| div().into_any_element());
        let content = surfaces.root(content);
        if !self.intrinsic {
            // Cached AnyView lays its root out independently. Flex growth
            // alone has no definite parent there, so give bounded leaves the
            // same full-size root that reserves their outer cache bounds.
            let measured = self.bounds.clone();
            return if self.cached {
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(content)
                    .child(
                        canvas(
                            move |bounds, _, _| measured.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .into_any_element()
            } else {
                content
            };
        }
        if self.bounds_subscription.is_none() {
            self.bounds_subscription = Some(cx.observe_window_bounds(window, |view, _, cx| {
                view.dirty.set(true);
                cx.notify();
            }));
        }
        let height = self.height.clone();
        let measured = self.bounds.clone();
        div()
            .relative()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(content)
            .child(
                canvas(
                    move |bounds, _, _| {
                        height.set(Some(bounds.size.height));
                        measured.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}
fn cached_region<M: RegionModel>(
    view: Entity<RegionView<M>>,
    style: gpui::StyleRefinement,
) -> gpui::ViewElement<AnyView> {
    AnyView::from(view).cached(style)
}

fn mounted_region<M: RegionModel>(
    view: Entity<RegionView<M>>,
    style: gpui::StyleRefinement,
    cx: &App,
) -> AnyElement {
    let state = view.read(cx);
    let document = state.document.clone();
    let element = if !state.cached {
        AnyView::from(view).into_any_element()
    } else if state.intrinsic && (state.dirty.get() || state.height.get().is_none()) {
        // Measuring: the view takes its natural height inside the box the
        // caller styled, where the cached element below lays it out at the
        // measured height, so both kinds of frame place it alike.
        let mut measuring = div();
        measuring.style().refine(&style);
        measuring.child(AnyView::from(view)).into_any_element()
    } else {
        let style = if state.intrinsic {
            style.h(state.height.get().unwrap())
        } else {
            style
        };
        cached_region(view, style).into_any_element()
    };
    crate::document_selection::region(document, element)
}

/// Names `element` for the parity probe, which reports its laid-out bounds
/// under `id`; builds without the probe show the element as it is.
pub(crate) fn probe_region(id: &'static str, element: impl IntoElement) -> AnyElement {
    #[cfg(feature = "parity-probe")]
    {
        crate::parity_probe::Measured::new(id, element.into_any_element()).into_any_element()
    }
    #[cfg(not(feature = "parity-probe"))]
    {
        let _ = id;
        element.into_any_element()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Region {
    TopBar,
    Tooltip,
    Sidebar,
    Center,
    RightDock,
    Session(TabId),
    SessionHeader(TabId),
    Transcript(TabId),
    Composer(TabId),
    Edge,
}
pub(super) fn prune_region_views<M: RegionModel>(
    views: &mut HashMap<Region, Entity<RegionView<M>>>,
    live: &HashSet<TabId>,
) {
    views.retain(|key, _| match key {
        Region::Session(id)
        | Region::Composer(id)
        | Region::SessionHeader(id)
        | Region::Transcript(id) => live.contains(id),
        _ => true,
    });
}

impl ChroShell {
    pub(super) fn region(
        &self,
        key: Region,
        style: gpui::StyleRefinement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let existing = self.region_views.borrow().get(&key).cloned();
        let view = existing.unwrap_or_else(|| {
            let view = RegionView::new_scoped(
                &cx.entity(),
                key,
                Rc::new(move |shell: &mut ChroShell, window, cx| match key {
                    Region::Edge => shell.render_edge(window, cx),
                    Region::TopBar => shell.top_bar(window, cx),
                    Region::Tooltip => div()
                        .absolute()
                        .inset_0()
                        .children(
                            shell.surfaces.render_overlay(
                                "tooltip",
                                shell
                                    .tooltip
                                    .visible()
                                    .map(|text| (text.to_owned(), shell.tooltip_anchor)),
                                POPUP_DURATION,
                                |(text, anchor)| shell.tooltip_overlay(text, anchor, window),
                            ),
                        )
                        .into_any_element(),
                    Region::Sidebar => shell.left_dock(cx),
                    Region::Center => shell.center(cx),
                    Region::RightDock => shell.right_dock(window, cx),
                    Region::Session(id) => {
                        let tab = shell.surface_tab(id).cloned();
                        tab.map(|tab| shell.session_content(&tab, cx))
                            .unwrap_or_else(|| div().into_any_element())
                    }
                    Region::SessionHeader(id) | Region::Transcript(id) => {
                        let tab = shell.surface_tab(id).cloned();
                        tab.map(|tab| {
                            if matches!(key, Region::Transcript(_)) {
                                shell.session_transcript(&tab, cx)
                            } else {
                                shell.session_header(&tab, cx)
                            }
                        })
                        .unwrap_or_else(|| div().into_any_element())
                    }
                    Region::Composer(id) => shell.composer_area(
                        id,
                        None,
                        Some(f32::from(window.viewport_size().height)),
                        cx,
                    ),
                }),
                cx,
            );
            view.update(cx, |view, _| {
                // The deferred tooltip must sample its exit animation after
                // the trigger disappears, including when an archive row is restored.
                view.cached = !matches!(key, Region::Center | Region::Session(_) | Region::Tooltip)
            });
            if matches!(key, Region::Composer(_) | Region::SessionHeader(_)) {
                view.update(cx, |view, cx| {
                    view.intrinsic = true;
                    if let Region::Composer(id) = key {
                        if let Some(input) = self.composers.get(&id) {
                            view._subscriptions.push(cx.observe(input, |view, _, cx| {
                                let _ = view.model.update(cx, |shell, _| shell.root_work.changed());
                                view.dirty.set(true);
                                cx.notify();
                            }));
                        }
                    }
                });
            }
            let (sessions, workspace, documents, settings, agents) = (
                self.sessions.clone(),
                self.workspace_store.clone(),
                self.documents.clone(),
                self.settings.clone(),
                self.agents.clone(),
            );
            view.update(cx, |view, cx| {
                view.follow(
                    &sessions,
                    key,
                    |shell, key, changes, _| shell.region_shows_session_change(key, changes),
                    cx,
                );
                view.follow(
                    &workspace,
                    key,
                    ChroShell::region_shows_workspace_change,
                    cx,
                );
                view.follow(&documents, key, ChroShell::region_shows_document_change, cx);
                view.follow(&settings, key, ChroShell::region_shows_settings_change, cx);
                view.follow(&agents, key, ChroShell::region_shows_agent_change, cx);
            });
            self.region_views.borrow_mut().insert(key, view.clone());
            view
        });
        // Structural containers stay uncached. The independent header,
        // transcript and composer own the expensive cached subtrees.
        mounted_region(view, style, cx)
    }
    pub(super) fn region_render_counts(&self, cx: &App) -> std::collections::BTreeMap<String, u64> {
        self.region_views
            .borrow()
            .iter()
            .map(|(key, view)| (format!("{key:?}"), view.read(cx).renders))
            .chain(self.conversation_render_counts(cx))
            .collect()
    }
    pub(super) fn region_model_notification_counts(
        &self,
        cx: &App,
    ) -> std::collections::BTreeMap<String, u64> {
        self.region_views
            .borrow()
            .iter()
            .map(|(key, view)| (format!("{key:?}"), view.read(cx).model_notifications))
            .collect()
    }
    /// How many times each region's view was told to redraw.
    #[cfg(test)]
    pub(super) fn region_notifications(&self, cx: &App) -> HashMap<Region, u64> {
        self.region_views
            .borrow()
            .iter()
            .map(|(key, view)| (*key, view.read(cx).model_notifications))
            .collect()
    }

    /// Forgets every region's measured bounds and redraws them all, so the
    /// next frame measures exactly the regions it paints.
    #[cfg(feature = "parity-probe")]
    pub(super) fn remeasure_regions(&self, cx: &mut Context<Self>) {
        for view in self.region_views.borrow().values() {
            view.update(cx, |view, cx| {
                view.bounds.set(None);
                view.dirty.set(true);
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(super) fn notify_region(&self, key: Region, cx: &mut Context<Self>) {
        if let Some(view) = self.region_views.borrow().get(&key) {
            view.update(cx, |view, cx| {
                view.dirty.set(true);
                cx.notify();
            });
        } else {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Model {
        surfaces: SurfaceStore,
        height: Pixels,
        renders: [Rc<Cell<usize>>; 2],
        clicks: usize,
    }
    struct Root {
        model: Entity<Model>,
        regions: [Entity<RegionView<Model>>; 2],
    }
    impl RegionModel for Model {
        fn surface_store(&mut self) -> &mut SurfaceStore {
            &mut self.surfaces
        }
        fn region_failed(
            &mut self,
            _: Box<dyn std::any::Any + Send>,
            _: &mut Window,
            _: &mut Context<Self>,
        ) -> AnyElement {
            self.clicks += 1;
            div().into_any_element()
        }
    }
    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .size_full()
                .children(self.regions.iter().map(|view| {
                    cached_region(
                        view.clone(),
                        gpui::StyleRefinement::default().w(px(200.0)).h_full(),
                    )
                }))
        }
    }
    fn fixture(cx: &mut Context<Root>) -> Root {
        let model = cx.new(|cx| Model {
            surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
            height: px(40.0),
            renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
            clicks: 0,
        });
        let regions = std::array::from_fn(|index| {
            RegionView::new(
                &model,
                Rc::new(move |model, _, cx| {
                    model.renders[index].set(model.renders[index].get() + 1);
                    div()
                        .id("region")
                        .w(px(200.0))
                        .h_full()
                        .overflow_y_scroll()
                        .hover(|style| style.bg(gpui::rgb(0x333333)))
                        .on_click(cx.listener(|model, _, _, _| model.clicks += 1))
                        .child(div().h(px(2000.0)))
                        .into_any_element()
                }),
                cx,
            )
        });
        Root { model, regions }
    }
    struct IntrinsicRoot {
        model: Entity<Model>,
        region: Entity<RegionView<Model>>,
        style: gpui::StyleRefinement,
        following_y: Rc<Cell<Pixels>>,
    }
    impl IntrinsicRoot {
        fn new(height: Pixels, style: gpui::StyleRefinement, cx: &mut Context<Self>) -> Self {
            let model = cx.new(|cx| Model {
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                height,
                renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
                clicks: 0,
            });
            let region = RegionView::new(
                &model,
                Rc::new(|model, _, _| div().h(model.height).w_full().into_any_element()),
                cx,
            );
            region.update(cx, |view, _| view.intrinsic = true);
            Self {
                model,
                region,
                style,
                following_y: Rc::new(Cell::new(Pixels::ZERO)),
            }
        }
    }
    impl Render for IntrinsicRoot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let following = self.following_y.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(mounted_region(self.region.clone(), self.style.clone(), cx))
                .child(
                    canvas(
                        move |bounds, _, _| following.set(bounds.origin.y),
                        |_, _, _, _| {},
                    )
                    .w_full()
                    .h(px(1.0)),
                )
        }
    }
    impl gpui::EventEmitter<RegionInvalidation> for Model {}
    #[gpui::test]
    fn transcript_presentation_changes_leave_sidebar_cached(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let tab = TabId(Uuid::new_v4());
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture(cx);
            root.regions = std::array::from_fn(|index| {
                RegionView::new_scoped(
                    &root.model,
                    if index == 0 {
                        Region::Transcript(tab)
                    } else {
                        Region::Sidebar
                    },
                    Rc::new(move |model, _, _| {
                        model.renders[index].set(model.renders[index].get() + 1);
                        div().size_full().into_any_element()
                    }),
                    cx,
                )
            });
            root
        });
        cx.run_until_parked();
        let model = root.read_with(cx, |root, _| root.model.clone());
        let counts = model.read_with(cx, |model, _| model.renders.clone());
        let before = counts.each_ref().map(|count| count.get());
        for _ in 0..4 {
            // Request/step/detail measurements and action hover all publish
            // transcript presentation, not workspace/sidebar data.
            model.update(cx, |_, cx| cx.emit(RegionInvalidation::transcripts([tab])));
            cx.run_until_parked();
        }
        assert_eq!(counts[0].get(), before[0] + 4);
        assert_eq!(
            counts[1].get(),
            before[1],
            "transcript presentation must not rebuild the sidebar"
        );
    }
    #[gpui::test]
    fn regional_invalidation_updates_only_its_typed_subscriber(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture(cx);
            root.regions = std::array::from_fn(|index| {
                RegionView::new_scoped(
                    &root.model,
                    if index == 0 {
                        Region::Sidebar
                    } else {
                        Region::RightDock
                    },
                    Rc::new(move |model, _, _| {
                        model.renders[index].set(model.renders[index].get() + 1);
                        div().size_full().into_any_element()
                    }),
                    cx,
                )
            });
            root
        });
        cx.run_until_parked();
        let model = root.read_with(cx, |root, _| root.model.clone());
        let counts = model.read_with(cx, |model, _| model.renders.clone());
        let before = counts.each_ref().map(|count| count.get());
        model.update(cx, |_, cx| {
            cx.emit(RegionInvalidation {
                all: false,
                regions: HashSet::from([Region::Sidebar]),
            })
        });
        cx.run_until_parked();
        assert_eq!(
            counts[0].get(),
            before[0] + 1,
            "the subscribed sidebar must receive its data update"
        );
        assert_eq!(
            counts[1].get(),
            before[1],
            "an unrelated dock must retain its cache"
        );
        model.update(cx, |_, cx| {
            cx.emit(RegionInvalidation {
                all: true,
                regions: HashSet::new(),
            })
        });
        cx.run_until_parked();
        assert_eq!(
            counts[1].get(),
            before[1] + 1,
            "global appearance/layout changes still invalidate every region"
        );
    }
    #[test]
    fn regional_invalidation_prepares_on_native_bounds_and_scale_change() {
        let mut work = RootWork::default();
        let bounds = gpui::size(px(800.), px(600.));
        work.sync_window_inputs(bounds, 2.);
        assert!(work.take_prepare());
        work.sync_window_inputs(bounds, 2.);
        assert!(!work.take_prepare());
        work.sync_window_inputs(gpui::size(px(810.), px(600.)), 2.);
        assert!(
            work.take_prepare(),
            "system resize must update layout preparation without a model notification"
        );
        work.sync_window_inputs(gpui::size(px(810.), px(600.)), 1.);
        assert!(
            work.take_prepare(),
            "moving between display scales must reprepare the view"
        );
    }
    #[test]
    fn regional_invalidation_skips_shell_work_on_unchanged_input() {
        let mut work = RootWork::default();
        work.changed();
        assert!(work.take_prepare());
        for _ in 0..120 {
            assert!(
                !work.take_prepare(),
                "ancestor traversal must not redo model preparation"
            );
        }
        work.changed();
        assert!(work.take_prepare());
        assert!(!work.take_prepare());
    }
    #[gpui::test]
    fn regional_invalidation_publishes_accessibility_on_native_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut work = RootWork::default();
            let bounds = gpui::size(px(800.), px(600.));
            let first = cx.focus_handle();
            let second = cx.focus_handle();
            assert!(work.accessibility_due(Some(first.clone()), bounds, 2., 0));
            assert!(!work.accessibility_due(Some(first), bounds, 2., 0));
            assert!(work.accessibility_due(Some(second), bounds, 2., 0));
        });
    }
    #[test]
    fn regional_invalidation_publishes_accessibility_on_data_bounds_or_scale() {
        let mut work = RootWork::default();
        let bounds = gpui::size(px(800.), px(600.));
        assert!(work.accessibility_due(None, bounds, 2., 0));
        assert!(
            !work.accessibility_due(None, bounds, 2., 0),
            "unchanged hover must not rebuild the accessibility tree"
        );
        work.changed();
        assert!(work.accessibility_due(None, bounds, 2., 0));
        assert!(
            work.accessibility_due(None, bounds, 2., 1),
            "scroll/growth geometry changes must update accessibility even at fixed native bounds"
        );
        assert!(!work.accessibility_due(None, bounds, 2., 1));
        assert!(work.accessibility_due(None, gpui::size(px(810.), px(600.)), 2., 0));
        assert!(work.accessibility_due(None, gpui::size(px(810.), px(600.)), 1., 0));
    }

    #[gpui::test]
    fn changed_composer_height_reflows_siblings_in_the_same_frame(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| {
            IntrinsicRoot::new(
                px(40.0),
                gpui::StyleRefinement::default().w_full().flex_none(),
                cx,
            )
        });
        cx.run_until_parked();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let (model, following) =
            root.read_with(cx, |root, _| (root.model.clone(), root.following_y.clone()));
        assert_eq!(following.get(), px(40.0));
        model.update(cx, |model, cx| {
            model.height = px(140.0);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            following.get(),
            px(140.0),
            "multiline input must grow its layout before the next sibling is positioned"
        );
    }

    /// A region sized by its content lays out in two kinds of frame: one
    /// that measures it after a change, and the cached ones after that. Both
    /// place it where its caller's style says, so nothing moves when the
    /// next frame reuses the measurement.
    #[gpui::test]
    fn an_intrinsic_region_keeps_its_place_between_measuring_and_cached_frames(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| {
            IntrinsicRoot::new(
                px(40.0),
                gpui::StyleRefinement::default()
                    .w(px(120.0))
                    .ml(px(30.0))
                    .mt(px(10.0))
                    .flex_none(),
                cx,
            )
        });
        let region = root.read_with(cx, |root, _| root.region.clone());
        let bounds = |cx: &mut gpui::VisualTestContext| {
            region.read_with(cx, |view, _| {
                view.bounds.get().expect("the region is laid out")
            })
        };
        cx.run_until_parked();
        let measuring = bounds(cx);
        assert_eq!(
            measuring,
            Bounds::new(
                gpui::point(px(30.0), px(10.0)),
                gpui::size(px(120.0), px(40.0))
            ),
            "a measuring frame places the region by its caller's style"
        );
        // A frame of the root alone reuses the measured height.
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            bounds(cx),
            measuring,
            "the cached frame keeps the region's place"
        );
        // A change of the region measures it again.
        region.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(bounds(cx), measuring, "measuring again keeps it there");
    }

    struct PromptRoot {
        input: Entity<PromptInput>,
        sibling: Entity<RegionView<Model>>,
        model: Entity<Model>,
    }
    impl Render for PromptRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .h(px(40.0))
                        .overflow_hidden()
                        .child(self.input.clone()),
                )
                .child(cached_region(
                    self.sibling.clone(),
                    gpui::StyleRefinement::default().w_full().h(px(100.0)),
                ))
        }
    }
    #[gpui::test]
    fn revealing_a_multiline_caret_does_not_refresh_unrelated_regions(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| fluid_ui::init(fluid_ui::Appearance::Light, false, cx));
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let model = cx.new(|cx| Model {
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                height: px(40.0),
                renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
                clicks: 0,
            });
            let sibling = RegionView::new(
                &model,
                Rc::new(|model, _, _| {
                    model.renders[0].set(model.renders[0].get() + 1);
                    div().size_full().into_any_element()
                }),
                cx,
            );
            let input = PromptInput::build(cx, "");
            input.update(cx, |input, cx| {
                input.set_min_height(20.0, cx);
                input.set_max_height(40.0, cx);
                input.focus_handle().focus(window, cx);
            });
            window.activate_window();
            PromptRoot {
                input,
                sibling,
                model,
            }
        });
        cx.run_until_parked();
        let (input, count) = root.read_with(cx, |root, cx| {
            (root.input.clone(), root.model.read(cx).renders[0].clone())
        });
        let before = count.get();
        cx.update(|window, app| {
            assert!(
                window.is_window_active(),
                "the fixture must exercise an active input"
            );
            input.update(app, |input, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    input,
                    None,
                    &"line\n".repeat(40),
                    window,
                    cx,
                )
            });
        });
        cx.run_until_parked();
        assert_eq!(count.get(),before,"caret scrolling must request an input frame instead of globally refreshing cached panels");
    }

    struct SurfaceRoot {
        model: Entity<Model>,
        region: Entity<RegionView<Model>>,
    }
    impl Render for SurfaceRoot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let surfaces = self.model.read(cx).surfaces.clone();
            surfaces.begin_frame();
            surfaces.root(
                div()
                    .size_full()
                    .child(cached_region(
                        self.region.clone(),
                        gpui::StyleRefinement::default().size_full(),
                    ))
                    .into_any_element(),
            )
        }
    }
    #[gpui::test]
    fn cached_regions_keep_ownership_of_their_surface_lifetimes(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let model = cx.new(|cx| Model {
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                height: px(40.0),
                renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
                clicks: 0,
            });
            let region = RegionView::new(
                &model,
                Rc::new(|model, _, _| {
                    div()
                        .size_full()
                        .children(model.surfaces.render(
                            "owned",
                            Some(()),
                            Duration::from_millis(150),
                            |_| div().size_full().into_any_element(),
                        ))
                        .into_any_element()
                }),
                cx,
            );
            SurfaceRoot { model, region }
        });
        cx.run_until_parked();
        let store = root.read_with(cx, |root, cx| root.region.read(cx).surfaces.clone());
        assert!(
            store.is_mounted("owned"),
            "a region must own the surface state used by its render methods"
        );
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(
            store.is_mounted("owned"),
            "an unrelated root frame must not prune cached popup/reveal state"
        );
    }

    #[gpui::test]
    fn a_region_panic_restores_parent_state_and_reaches_the_error_boundary(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture(cx);
            root.model.update(cx, |model, _| {
                model.surfaces.begin_frame();
                let _ = model
                    .surfaces
                    .render("parent-owned", Some(()), Duration::ZERO, |_| {
                        div().into_any_element()
                    });
            });
            root.regions[0] = RegionView::new(
                &root.model,
                Rc::new(|_, _, _| panic!("region boundary regression")),
                cx,
            );
            root
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let model = root.model.read(cx);
            assert_eq!(
                model.clicks, 1,
                "region constructor failures must reach the model error boundary"
            );
            assert!(
                model.surfaces.is_mounted("parent-owned"),
                "the parent surface store must be restored before handling the failure"
            );
        });
    }

    struct DocumentRoot {
        region: Entity<RegionView<Model>>,
        document: crate::document_selection::SharedDocumentSelection,
        _model: Entity<Model>,
    }
    impl Render for DocumentRoot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.document.borrow_mut().begin_frame();
            let _scope = DocumentScope::enter(self.document.clone());
            div().size_full().child(mounted_region(
                self.region.clone(),
                gpui::StyleRefinement::default().size_full(),
                cx,
            ))
        }
    }
    #[gpui::test]
    fn page_selection_keeps_text_from_cached_regions(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        cx.update(|cx| fluid_ui::init(fluid_ui::Appearance::Light, false, cx));
        let (root, cx) = cx.add_window_view(|_, cx| {
            let model = cx.new(|cx| Model {
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                height: px(40.0),
                renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
                clicks: 0,
            });
            let region = RegionView::new(
                &model,
                Rc::new(|_, _, _| {
                    div()
                        .size_full()
                        .document_child("cached chrome")
                        .into_any_element()
                }),
                cx,
            );
            DocumentRoot {
                region,
                document: Rc::default(),
                _model: model,
            }
        });
        cx.run_until_parked();
        let document = root.read_with(cx, |root, _| root.document.clone());
        assert!(
            document.borrow_mut().select_all(),
            "deferred region rendering must retain its document scope"
        );
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            document.borrow().selected_text().as_deref(),
            Some("cached chrome"),
            "an unrelated frame must not erase text retained by a cached view"
        );
    }

    #[gpui::test]
    fn closing_a_tab_releases_all_its_region_views(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let closed = TabId(Uuid::new_v4());
        let live = TabId(Uuid::new_v4());
        let (views, weak, _model) = cx.update(|cx| {
            let model = cx.new(|cx| Model {
                surfaces: SurfaceStore::new(crate::shell::host::ShellHost::clock(cx)),
                height: px(40.0),
                renders: std::array::from_fn(|_| Rc::new(Cell::new(0))),
                clicks: 0,
            });
            let mut views = HashMap::new();
            let mut weak = Vec::new();
            for id in [closed, live] {
                for key in [
                    Region::Session(id),
                    Region::SessionHeader(id),
                    Region::Transcript(id),
                    Region::Composer(id),
                ] {
                    let view =
                        RegionView::new(&model, Rc::new(|_, _, _| div().into_any_element()), cx);
                    if id == closed {
                        weak.push(view.downgrade());
                    }
                    views.insert(key, view);
                }
            }
            prune_region_views(&mut views, &HashSet::from([live]));
            (views, weak, model)
        });
        cx.run_until_parked();
        assert!(
            weak.iter().all(|view| view.upgrade().is_none()),
            "closed header/transcript subscriptions must not retain stale tabs"
        );
        assert_eq!(views.len(), 4, "all regions for a live surface must remain");
    }

    #[gpui::test]
    fn a_bounded_cached_region_gives_its_flex_children_a_real_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::shell::host::ManualClock::install);
        let height = Rc::new(Cell::new(Pixels::ZERO));
        let (root, cx) = cx.add_window_view(|_, cx| {
            let root = fixture(cx);
            let observed = height.clone();
            root.regions[0].update(cx, |view, _| {
                view.draw = Rc::new(move |_, _, _| {
                    let observed = observed.clone();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            canvas(
                                move |bounds, _, _| observed.set(bounds.size.height),
                                |_, _, _, _| {},
                            )
                            .size_full(),
                        )
                        .into_any_element()
                })
            });
            root
        });
        cx.run_until_parked();
        assert!(
            height.get() > px(100.0),
            "a flex-only cached root must fill its reserved viewport instead of collapsing to zero"
        );
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(height.get() > px(100.0));
    }

    #[gpui::test]
    fn hover_and_scroll_keep_unrelated_regions_cached(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| fixture(cx));
        cx.run_until_parked();
        let counts = root.read_with(cx, |root, cx| root.model.read(cx).renders.clone());
        let before = counts[1].get();
        cx.update(|window, app| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(MouseMoveEvent {
                    position: gpui::point(px(20.0), px(20.0)),
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                app,
            );
        });
        cx.run_until_parked();
        cx.update(|window, app| {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(ScrollEvent {
                    position: gpui::point(px(20.0), px(20.0)),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-20.0))),
                    ..Default::default()
                }),
                app,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            counts[1].get(),
            before,
            "input in the left region must not rebuild its sibling"
        );
        assert!(counts[0].get() > 1, "the affected region must update");
    }
    #[gpui::test]
    fn shared_data_and_geometry_invalidate_region_caches(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        let (root, cx) = cx.add_window_view(|_, cx| fixture(cx));
        cx.run_until_parked();
        let model = root.read_with(cx, |root, _| root.model.clone());
        let counts = model.read_with(cx, |model, _| model.renders.clone());
        let before = counts.each_ref().map(|count| count.get());
        model.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(
            counts
                .iter()
                .zip(before)
                .all(|(count, before)| count.get() > before),
            "shared data must update both dependent views"
        );
        let before = counts.each_ref().map(|count| count.get());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(
            counts
                .iter()
                .zip(before)
                .all(|(count, before)| count.get() > before),
            "refresh must rebuild cached geometry"
        );
    }
}
