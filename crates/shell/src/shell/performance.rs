//! Isolated interaction input scripts. They dispatch ordinary window events;
//! the product's rendering, loading and persistence paths remain in use.

use super::*;

pub(super) fn workspace_content_ready(
    sidebar_ready: bool,
    project_active: bool,
    overview_composer_ready: bool,
    session_ready: bool,
) -> bool {
    sidebar_ready && project_active && (overview_composer_ready || session_ready)
}

fn drag_offset(index: usize, events: usize, distance: f32) -> f32 {
    let progress = index as f32 / events.saturating_sub(1).max(1) as f32;
    distance
        * if progress <= 0.5 {
            progress * 2.0
        } else {
            (1.0 - progress) * 2.0
        }
}

fn window_metadata(
    perf: &dyn crate::performance_host::PerformanceHost,
    window: &Window,
) -> serde_json::Value {
    let mut metadata = serde_json::json!({
        "width": f32::from(window.viewport_size().width),
        "height": f32::from(window.viewport_size().height),
        "scale_factor": window.scale_factor(),
        "maximum_fps": null,
        "native_window_id": null,
    });
    perf.describe_window(window, &mut metadata);
    metadata
}

fn render_phase_delta(
    before: gpui::RenderPhaseStatistics,
    after: gpui::RenderPhaseStatistics,
) -> serde_json::Value {
    serde_json::json!({
        "scenes":after.scenes-before.scenes,
        "presentations":after.presentations-before.presentations,
        "scene_cpu_ms":(after.scene_cpu_nanos-before.scene_cpu_nanos) as f64/1e6,
        "scene_wall_ms":(after.scene_wall_nanos-before.scene_wall_nanos) as f64/1e6,
        "renderer_cpu_ms":(after.present_cpu_nanos-before.present_cpu_nanos) as f64/1e6,
        "renderer_wall_ms":(after.present_wall_nanos-before.present_wall_nanos) as f64/1e6,
        "graphite_sources":(0..3).map(|i| serde_json::json!({
            "source":(["root","new_child","stable_child"][i]),
            "calls":after.graphite_sources[i].calls-before.graphite_sources[i].calls,
            "cpu_ms":(after.graphite_sources[i].cpu_nanos-before.graphite_sources[i].cpu_nanos) as f64/1e6,
            "wall_ms":(after.graphite_sources[i].wall_nanos-before.graphite_sources[i].wall_nanos) as f64/1e6,
        })).collect::<Vec<_>>(),
        "child_raster_hits":after.child_raster_hits-before.child_raster_hits,
        "child_raster_misses":after.child_raster_misses-before.child_raster_misses,
        "graphite_calls":after.graphite_calls-before.graphite_calls,
        "graphite_cpu_ms":(after.graphite_cpu_nanos-before.graphite_cpu_nanos) as f64/1e6,
        "graphite_wall_ms":(after.graphite_wall_nanos-before.graphite_wall_nanos) as f64/1e6,
        "root_raster_frames":after.root_raster_frames-before.root_raster_frames,
        "root_full_replays":after.root_full_replays-before.root_full_replays,
        "root_target_pixels":after.root_target_pixels-before.root_target_pixels,
        "root_damage_pixels":after.root_damage_pixels-before.root_damage_pixels,
        "root_total_commands":after.root_total_commands-before.root_total_commands,
        "root_recorded_commands":after.root_recorded_commands-before.root_recorded_commands,
        "clock_failures":after.clock_failures-before.clock_failures,
    })
}

fn list_profile_delta(
    before: gpui::ListLayoutStatistics,
    after: gpui::ListLayoutStatistics,
) -> serde_json::Value {
    serde_json::json!({"scroll_events":after.scroll_events-before.scroll_events,"momentum_events":after.momentum_events-before.momentum_events,"layout_cache_hits":after.layout_cache_hits-before.layout_cache_hits,"row_layouts":after.row_layouts-before.row_layouts,"repeated_row_layouts":after.repeated_row_layouts-before.repeated_row_layouts,"render_cpu_ms":(after.render_cpu_nanos-before.render_cpu_nanos)as f64/1e6,"layout_cpu_ms":(after.layout_cpu_nanos-before.layout_cpu_nanos)as f64/1e6,"prepaint_cpu_ms":(after.prepaint_cpu_nanos-before.prepaint_cpu_nanos)as f64/1e6,"clock_failures":after.clock_failures-before.clock_failures})
}

impl ChroShell {
    fn transcript_list_profile(&self, cx: &App) -> gpui::ListLayoutStatistics {
        self.transcript_fixture_state(cx)
            .map(|state| state.layout_statistics())
            .unwrap_or_default()
    }
    fn idle_composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.active_surface_tab()
            .and_then(|tab| self.composers.get(&tab.id))
            .is_some_and(|input| input.read(cx).focus_handle().is_focused(window))
    }

    /// Observe a real open conversation without synthetic input or refreshes
    /// during the measurement interval. Ordinary feeds and animations run.
    pub(super) fn start_idle_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let scroll_scenario =
            perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("transcript-scroll");
        let interaction_scenario =
            scroll_scenario || perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("interaction");
        let running_scenario =
            perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("running-session");
        let task = perf
            .setting("CHRO_PERF_TASK_ID")
            .and_then(|value| value.parse::<TaskId>().ok());
        let idle_ms = perf
            .setting("CHRO_PERF_IDLE_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(30_000)
            .clamp(1_000, 60_000);
        let intervals = perf
            .setting("CHRO_PERF_INTERVALS")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 3);
        let exit = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let activate = perf.flag("CHRO_PERF_ACTIVATE");
        let focus_composer = perf.flag("CHRO_PERF_FOCUS_COMPOSER");
        let deactivate = perf.flag("CHRO_PERF_DEACTIVATE");
        let handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let started = perf.now();
            let mut failure = task.is_none().then(|| "idle requires CHRO_PERF_TASK_ID in an isolated profile".to_string());
            let mut ready = false;
            while failure.is_none() && perf.now().saturating_duration_since(started) < Duration::from_secs(60) {
                let observation = handle.update(cx, |_, window, app| {
                    shell.update(app, |shell, cx| {
                        if !shell.resize_fixture_ready(task.unwrap(), 0, window, cx)? { return Ok(false); }
                        Ok(matches!(shell.conversation_model.read(cx).stream(task.unwrap()), Some(ConversationStreamState::Ready))
                            && (!running_scenario || shell.sessions.read(cx).backend_tasks().iter().any(|record| record.id == task.unwrap() && shell.session_activity(record, cx).is_busy())))
                    })
                });
                match observation {
                    Ok(Ok(Ok(true))) => { ready = true; break; }
                    Ok(Ok(Ok(false))) => {}
                    Ok(Ok(Err(error))) => { failure = Some(error); break; }
                    _ => { failure = Some("idle fixture window closed".into()); break; }
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            if !ready && failure.is_none() { failure = Some("idle fixture readiness exceeded 60 seconds".into()); }
            if scroll_scenario && ready {let _ = shell.update(cx,|shell,cx|shell.prepare_transcript_scroll_fixture(cx));}
            let _ = shell.update(cx, |shell, cx| {
                shell.performance_activity = Some("idle");
                cx.notify();
            });
            if let Some(marker) = perf.setting("CHRO_PERF_READY_MARKER").map(PathBuf::from) {
                let _ = perf.write(&marker, "ready\n");
            }
            let activation_changes = Rc::new(Cell::new(0_u64));
            let _activation_subscription = handle.update(cx, |_, window, app| {
                if activate { window.activate_window(); app.activate(true); }
                shell.update(app, |shell, cx| {
                    if focus_composer {
                        if let Some(input) = shell.active_surface_tab().and_then(|tab| shell.composers.get(&tab.id)) {
                            input.read(cx).focus_handle().focus(window, cx);
                        }
                    }
                    if deactivate {
                        perf.deactivate_app();
                    }
                    let changes = activation_changes.clone();
                    cx.observe_window_activation(window, move |_, _, _| changes.set(changes.get() + 1))
                })
            }).ok().and_then(Result::ok);
            // Exclude restoration, focus recovery and finite entrance motion.
            cx.background_executor().timer(Duration::from_millis(500)).await;
            // Native app activation may arrive after the first key-window request.
            // Complete setup once, then leave focus untouched during measurement.
            if activate { let _ = handle.update(cx, |_, window, _| window.activate_window()); }
            cx.background_executor().timer(Duration::from_millis(2500)).await;
            // Repeated intervals observe the same process, without resetting
            // focus, data, animation clocks or UI between reports.
            for interval_index in 0..intervals {
            let activation_before = activation_changes.get();
            let native_at_start = handle.update(cx, |_, window, _| window_metadata(&*perf, window)).ok();
            let active_at_start = handle.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false);
            let edge_before = perf.auxiliary_window().and_then(|edge| edge.update(cx, |_, window, _| window.frame_statistics()).ok()).unwrap_or_default();
            let composer_focused_at_start = handle.update(cx, |_, window, app| shell.read_with(app, |shell, cx| shell.idle_composer_focused(window, cx))).ok().and_then(Result::ok).unwrap_or(false);
            let before = shell.read_with(cx, |shell, _| shell.metrics.root_frame_count()).unwrap_or(0);
            let regions_before = shell.read_with(cx,|shell,app|shell.region_render_counts(app)).unwrap_or_default();
            let models_before = shell.read_with(cx,|shell,app|shell.region_model_notification_counts(app)).unwrap_or_default();
            let feed_revision_before = shell.read_with(cx,|shell,_|shell.feed.revision()).unwrap_or(0);
            let work_before = shell.read_with(cx, |shell, _| shell.metrics.frame_work_nanos()).unwrap_or(0);
            let scene_before = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let running_at_start = shell.read_with(cx, |shell, app| task.is_some_and(|task| shell.sessions.read(app).backend_tasks().iter().any(|record| record.id == task && shell.session_activity(record, app).is_busy()))).unwrap_or(false);
            let entry_count_before = shell.read_with(cx, |shell, app| task.map(|task| shell.conversation_model.read(app).entries(task).len()).unwrap_or(0)).unwrap_or(0);
            let root_work_before = shell.read_with(cx,|shell,_|(shell.root_work.preparations,shell.root_work.accessibility_publications)).unwrap_or_default();
            let render_profile_before=handle.update(cx,|_,window,_|window.render_phase_statistics()).unwrap_or_default();
            let edge_render_profile_before=perf.auxiliary_window().and_then(|edge|edge.update(cx,|_,window,_|window.render_phase_statistics()).ok()).unwrap_or_default();
            let callbacks_before = crate::metrics::idle::snapshot();
            let stream_traffic_before = perf.stream_traffic();
            let process_cpu_before = perf.process_cpu_seconds();
            let cpu_before = perf.thread_cpu_seconds();
            let quiet_started = perf.now();
            if let Some(marker) = perf.setting("CHRO_PERF_IDLE_MARKER").map(PathBuf::from) {
                let _ = perf.write(&marker, "idle\n");
            }
            let mut interaction_cases = Vec::new();
            if interaction_scenario {
                use gpui::EntityInputHandler;
                let phases: &[&str] = if scroll_scenario { &["wheel-scroll","trackpad-scroll","momentum-scroll","reverse-scroll"] } else { &["sidebar-hover", "transcript-hover", "transcript-scroll", "composer-typing", "sidebar-scroll", "file-tree-hover", "file-tree-scroll"] };
                for (phase_index,&label) in phases.iter().enumerate() {
                    if label.ends_with("scroll") && !(scroll_scenario && perf.flag("CHRO_PERF_EXTERNAL_SCROLL")) {
                        let _ = handle.update(cx, |_,window,app| {
                            let x = shell.read_with(app, |shell,_| if label.starts_with("sidebar") { shell.workspace.chrome.left_dock.width * 0.5 } else if label.starts_with("file-tree") { f32::from(window.viewport_size().width) - 100.0 } else { f32::from(window.viewport_size().width) * 0.55 }).unwrap_or(100.0);
                            window.dispatch_event(gpui::PlatformInput::MouseMove(MouseMoveEvent { position: gpui::point(px(x),px(300.0)), pressed_button:None,modifiers:Default::default() }),app);
                        });
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                    }
                    let active_before = handle.update(cx,|_,window,_|window.is_window_active()).unwrap_or(false);
                    let activation_before_phase=activation_changes.get();
                    let phase_started = perf.now();
                    let external_scroll = scroll_scenario && perf.flag("CHRO_PERF_EXTERNAL_SCROLL");
                    if external_scroll {
                        let _=perf.write(&report_path.with_extension(format!("phase-{phase_index}.json")),&serde_json::json!({"phase":label,"native":true}).to_string());
                    }

                    let render_phase_before=handle.update(cx,|_,window,_|window.render_phase_statistics()).unwrap_or_default();
                    let root_work_phase_before=shell.read_with(cx,|shell,_|(shell.root_work.preparations,shell.root_work.accessibility_publications)).unwrap_or_default();
                    let list_profile_before = shell.read_with(cx,|shell,app|shell.transcript_list_profile(app)).unwrap_or_default();
                    let phase_cpu = perf.thread_cpu_seconds();
                    let phase_scene = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
                    let region_counts = shell.read_with(cx,|shell,app|shell.region_render_counts(app)).unwrap_or_default();
                    let phase_roots = shell.read_with(cx, |shell, _| shell.metrics.root_frame_count()).unwrap_or(0);
                    let mut list_scroll_min = f32::INFINITY;
                    let mut list_scroll_max = f32::NEG_INFINITY;
                    let mut scroll_min = f32::INFINITY;
                    let mut scroll_max = f32::NEG_INFINITY;
                    let mut delivered = 0;
                    let mut dispatch_nanos=0_u128;
                    let mut max_lateness=Duration::ZERO;
                    // 120 Hz pointer/scroll input, 10 characters/s through the
                    // same EntityInputHandler entry point used by native text input.
                    for index in 0..360 {
                        let due = phase_started.saturating_add(Duration::from_micros(8_333) * index);
                        if let Some(delay) = Some(due.saturating_duration_since(perf.now())).filter(|delay| !delay.is_zero()) { cx.background_executor().timer(delay).await; }
                        if label == "composer-typing" && index % 12 != 0 { continue; }
                        if label == "wheel-scroll" && index % 6 != 0 { continue; }
                        max_lateness=max_lateness.max(perf.now().saturating_duration_since(due));
                        let dispatch_started=perf.now();
                        if !external_scroll { let _ = handle.update(cx, |_, window, app| {
                            if label == "composer-typing" {
                                let input = shell.read_with(app, |shell, _| shell.active_surface_tab().and_then(|tab| shell.composers.get(&tab.id)).cloned()).ok().flatten();
                                if let Some(input) = input { input.update(app, |input, cx| input.replace_text_in_range(None, if index % 120 == 108 { "\n" } else { "a" }, window, cx)); delivered += 1; }
                            } else {
                                let viewport = window.viewport_size();
                                let left = shell.read_with(app, |shell, _| shell.workspace.chrome.left_dock.width).unwrap_or(250.0);
                                let position = gpui::point(px(if label.starts_with("sidebar") { left * 0.5 } else if label.starts_with("file-tree") { f32::from(viewport.width) - 100.0 } else { f32::from(viewport.width) * 0.55 }), px(if label.ends_with("scroll") {400.0} else if label.starts_with("sidebar") { 100.0 + (index % 90) as f32 * 6.0 } else { 160.0 + (index % 60) as f32 * 5.0 }));
                                let event = if label.ends_with("scroll") {
                                    if scroll_scenario {
                                        let delta = if label == "wheel-scroll" { gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)) } else { gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(if label == "momentum-scroll" { 18.0 * (-(index as f32) / 85.0).exp() } else if label == "reverse-scroll" {-9.0} else {9.0}))) };
                                        let momentum_phase = if label == "momentum-scroll" {match index {0=>gpui::MomentumPhase::Began,359=>gpui::MomentumPhase::Ended,_=>gpui::MomentumPhase::Changed}} else {gpui::MomentumPhase::None};
                                        gpui::PlatformInput::Scroll(ScrollEvent { source: gpui::ScrollSource::Pointer, position, delta, momentum_phase, touch_phase: if label == "momentum-scroll" {gpui::TouchPhase::Ended} else {match index {0=>gpui::TouchPhase::Started,359=>gpui::TouchPhase::Ended,_=>gpui::TouchPhase::Moved}},modifiers:Default::default() })
                                    } else { gpui::PlatformInput::Scroll(ScrollEvent { source: gpui::ScrollSource::Pointer, position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px((if index < 180 { 5.0 } else { -5.0 }) * if label == "transcript-scroll" {1.0} else {-1.0}))), momentum_phase: Default::default(), touch_phase: match index { 0 => gpui::TouchPhase::Started, 359 => gpui::TouchPhase::Ended, _ => gpui::TouchPhase::Moved }, modifiers: Default::default() }) }
                                } else { gpui::PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Default::default() }) };
                                window.dispatch_event(event, app); delivered += 1;
                            }
                        });
                        }
                        dispatch_nanos+=perf.now().saturating_duration_since(dispatch_started).as_nanos();
                        if let Ok(Some(offset)) = shell.read_with(cx, |shell, app| {
                            let state = if label.starts_with("sidebar") { Some(shell.sidebar_list_state.clone()) }
                                else if label.starts_with("file-tree") { shell.active_workspace_scope(app).and_then(|scope|shell.file_tree_list_states.borrow().get(&scope).cloned()) }
                                else {None};
                            state.map(|state|f32::from(state.scroll_px_offset_for_scrollbar().y))
                        }) { list_scroll_min = list_scroll_min.min(offset); list_scroll_max = list_scroll_max.max(offset); }
                        if let Ok(Some((_, offset))) = shell.read_with(cx, |shell, app| shell.conversation_fixture_geometry(app)) {
                            scroll_min = scroll_min.min(offset); scroll_max = scroll_max.max(offset);
                        }
                    }
                    let seconds = perf.now().saturating_duration_since(phase_started).as_secs_f64();
                    let cpu = phase_cpu.zip(perf.thread_cpu_seconds()).map(|(b,a)| 100.0*(a-b)/seconds);
                    let end = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
                    let roots = shell.read_with(cx, |shell, _| shell.metrics.root_frame_count()).unwrap_or(0).saturating_sub(phase_roots);
                    let frames = end.frames.saturating_sub(phase_scene.frames);
                    let regions=shell.read_with(cx,|shell,app|shell.region_render_counts(app).into_iter().map(|(key,count)| {let before=region_counts.get(&key).copied().unwrap_or(0);(key,count.saturating_sub(before))}).collect::<std::collections::BTreeMap<_,_>>()).unwrap_or_default();
                    let active_after = handle.update(cx,|_,window,_|window.is_window_active()).unwrap_or(false);
                    let list_profile_after = shell.read_with(cx,|shell,app|shell.transcript_list_profile(app)).unwrap_or_default();
                    let render_phase_after=handle.update(cx,|_,window,_|window.render_phase_statistics()).unwrap_or_default();
                    let root_work_phase_after=shell.read_with(cx,|shell,_|(shell.root_work.preparations,shell.root_work.accessibility_publications)).unwrap_or_default();
                    let root_work_phase=serde_json::json!({"preparations":root_work_phase_after.0-root_work_phase_before.0,"accessibility_publications":root_work_phase_after.1-root_work_phase_before.1});
                    interaction_cases.push(serde_json::json!({"list_work":list_profile_delta(list_profile_before,list_profile_after),"render_cpu_phases":render_phase_delta(render_phase_before,render_phase_after),"root_work":root_work_phase,"window_active_at_start":active_before,"window_active_at_end":active_after,"activation_changes":activation_changes.get().saturating_sub(activation_before_phase),"region_renders":regions,"input_dispatch_ms":dispatch_nanos as f64/1e6,"max_delivery_lateness_ms":max_lateness.as_secs_f64()*1e3,"list_scroll_travel":(list_scroll_min.is_finite()).then_some(list_scroll_max-list_scroll_min),"transcript_scroll_travel":scroll_max-scroll_min,"phase":label,"delivered":delivered,"seconds":seconds,"main_thread_cpu_pct":cpu,"fps":frames as f64/seconds,"shell_renders_per_second":roots as f64/seconds,"shell_renders":roots,"frames":frames,"ms_per_frame":(frames>0).then(||end.work_nanos.saturating_sub(phase_scene.work_nanos) as f64/1e6/frames as f64)}));
                }
            } else { cx.background_executor().timer(Duration::from_millis(idle_ms)).await; }
            let seconds = perf.now().saturating_duration_since(quiet_started).as_secs_f64();
            let render_profile_after=handle.update(cx,|_,window,_|window.render_phase_statistics()).unwrap_or_default();
            let edge_render_profile_after=perf.auxiliary_window().and_then(|edge|edge.update(cx,|_,window,_|window.render_phase_statistics()).ok()).unwrap_or_default();
            let cpu_after = perf.thread_cpu_seconds();
            let process_cpu_after = perf.process_cpu_seconds();
            let scene_after = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let active_at_end = handle.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false);
            let edge_after = perf.auxiliary_window().and_then(|edge| edge.update(cx, |_, window, _| window.frame_statistics()).ok()).unwrap_or_default();
            let composer_focused_at_end = handle.update(cx, |_, window, app| shell.read_with(app, |shell, cx| shell.idle_composer_focused(window, cx))).ok().and_then(Result::ok).unwrap_or(false);
            let _ = shell.update(cx, |shell, cx| {
                let frames = shell.metrics.root_frame_count().saturating_sub(before);
                let cpu = cpu_before.zip(cpu_after).map(|(before, after)| 100.0 * (after - before) / seconds);
                let frame_work_ms = (frames > 0).then(|| shell.metrics.frame_work_nanos().saturating_sub(work_before) as f64 / 1_000_000.0 / frames as f64);
                let running_at_end = task.is_some_and(|task| shell.sessions.read(cx).backend_tasks().iter().any(|record| record.id == task && shell.session_activity(record, cx).is_busy()));
                let entry_count_after = task.map(|task| shell.conversation_model.read(cx).entries(task).len()).unwrap_or(0);
                let activity_verified = !running_scenario || (running_at_start && running_at_end && entry_count_after > entry_count_before);
                let mut report = serde_json::json!({
                    "schema_version":1, "interval_index":interval_index, "intervals":intervals, "scenario":if scroll_scenario {"transcript-scroll"} else if interaction_scenario { "interaction" } else if running_scenario { "running-session" } else { "idle" }, "interaction_cases":interaction_cases, "pid":perf.process_id(),
                    "task_running_at_start":running_at_start, "task_running_at_end":running_at_end,
                    "stream_progressed":entry_count_after > entry_count_before,
                    "fixture_ready":ready && failure.is_none() && shell.render_error_count == 0 && activity_verified,
                    "idle_cpu_target_met":cpu.is_some_and(|cpu| cpu <= 5.0),
                    "transcript_viewport":shell.conversation_fixture_geometry(cx).map(|(bounds,_)| serde_json::json!({"x":f32::from(bounds.origin.x),"y":f32::from(bounds.origin.y),"width":f32::from(bounds.size.width),"height":f32::from(bounds.size.height)})),
                    "error":failure, "seconds":seconds, "root_frames":frames, "transcript_projection_synced":shell.conversation_fixture_synced(cx),
                    "region_renders":shell.region_render_counts(cx).into_iter().map(|(key,count)| {let before=regions_before.get(&key).copied().unwrap_or(0);(key,count.saturating_sub(before))}).collect::<std::collections::BTreeMap<_,_>>(),
                    "window_frames":scene_after.frames.saturating_sub(scene_before.frames),
                    "display_callbacks":scene_after.display_callbacks.saturating_sub(scene_before.display_callbacks),
                    "process_cpu_pct":process_cpu_before.zip(process_cpu_after).map(|(before, after)| 100.0 * (after - before) / seconds),
                    "retained_frames":scene_after.retained_frames.saturating_sub(scene_before.retained_frames),
                    "window_work_ms_per_frame":(scene_after.frames > scene_before.frames).then(|| scene_after.work_nanos.saturating_sub(scene_before.work_nanos) as f64 / 1_000_000.0 / scene_after.frames.saturating_sub(scene_before.frames) as f64),
                    "entries_at_start":entry_count_before,
                    "entries_at_end":entry_count_after,
                    "idle_fps":scene_after.frames.saturating_sub(scene_before.frames) as f64 / seconds, "main_thread_cpu_pct":cpu,
                    "render_work_ms_per_frame":frame_work_ms,
                    "native_at_start":native_at_start,
                    "window_active":active_at_end,
                    "edge_frames":edge_after.frames.saturating_sub(edge_before.frames),
                    "edge_retained_frames":edge_after.retained_frames.saturating_sub(edge_before.retained_frames),
                    "edge_fps":edge_after.frames.saturating_sub(edge_before.frames) as f64 / seconds,
                    "edge_work_ms_per_frame":(edge_after.frames > edge_before.frames).then(|| edge_after.work_nanos.saturating_sub(edge_before.work_nanos) as f64 / 1_000_000.0 / edge_after.frames.saturating_sub(edge_before.frames) as f64),
                    "window_work_timing_scope":"Window::draw scene production; excludes native presentation and GPU execution",
                    "window_active_at_start":active_at_start,
                    "activation_changes_during_interval":activation_changes.get().saturating_sub(activation_before),
                    "composer_focused_at_start":composer_focused_at_start,
                    "composer_focused_at_end":composer_focused_at_end,
                    "runtime":shell.metrics.runtime_snapshot(),
                    "timing_scope":"shell construction and root layout/prepaint/paint; excludes GPU execution",
                });
                report["fixture_cardinality"] = serde_json::json!({
                    "running_tasks":shell.sessions.read(cx).backend_tasks().iter().filter(|task|shell.session_activity(task, cx).is_busy()).count(),
                    "conversation_entries":task.map(|task|shell.conversation_model.read(cx).entries(task).len()),
                    "conversation_rows":shell.transcript_fixture_state(cx).map(|state|state.item_count()),
                    "backend_tasks":shell.sessions.read(cx).backend_tasks().len(),
                    "sidebar_rows":shell.sidebar_rows_cached(cx).len(),
                    "file_tree_rows":shell.active_workspace_scope(cx).map(|scope|shell.file_tree_rows(scope, cx).len()),
                    "expanded_directories":shell.active_workspace_scope(cx).and_then(|scope|shell.file_tree_expanded.get(&scope).map(|v|v.len())),
                });
                report["invalidation"] = serde_json::json!({
                    "feed_revision_before":feed_revision_before,
                    "feed_revision_after":shell.feed.revision(),
                    "model_notifications":shell.region_model_notification_counts(cx).into_iter().map(|(key,count)| {let before=models_before.get(&key).copied().unwrap_or(0);(key,count.saturating_sub(before))}).collect::<std::collections::BTreeMap<_,_>>(),
                });
                report["render_cpu_phases"]=render_phase_delta(render_profile_before,render_profile_after);
                report["edge_render_cpu_phases"]=render_phase_delta(edge_render_profile_before,edge_render_profile_after);
                report["idle_callbacks"] = serde_json::json!(crate::metrics::idle::delta(&callbacks_before, &crate::metrics::idle::snapshot()));
                report["stream_traffic"] = serde_json::json!(ui_core::host::traffic::delta(&stream_traffic_before, &perf.stream_traffic()));
                report["idle_callback_profile"] =serde_json::json!(perf.setting("CHRO_PERF_IDLE_CALLBACKS").unwrap_or_default());
                report["root_work"]=serde_json::json!({"preparations":shell.root_work.preparations-root_work_before.0,"accessibility_publications":shell.root_work.accessibility_publications-root_work_before.1});
                report["tooltip"] = serde_json::json!({
                    "visible":shell.tooltip.visible().is_some(),
                    "anchor_contains_pointer":shell.tooltip_anchor.contains(&shell.pointer_position),
                });
                let report_json = serde_json::to_string_pretty(&report).unwrap();
                if intervals > 1 {
                    let _ = perf.write(&report_path.with_extension(format!("interval-{interval_index}.json")), &report_json);
                }
                let _ = perf.write(&report_path, &report_json);
                if exit && interval_index + 1 == intervals { cx.quit(); }
            });
            }
        }).detach();
    }

    pub(super) fn start_workspace_startup_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let expected = perf
            .setting("CHRO_PERF_PROJECT_ID")
            .and_then(|value| Uuid::parse_str(&value).ok())
            .map(backend_protocol::ProjectId::from_uuid);
        let exit_after_report = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let window_handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let started = perf.now();
            let mut failure = expected.is_none().then(|| "startup probe requires an isolated fixture project".to_string());
            let mut ready = false;
            while failure.is_none() && perf.now().saturating_duration_since(started) < Duration::from_secs(60) {
                let observation = shell.update(cx, |shell, cx| {
                    if shell.render_error_count != 0 {
                        return Err("render boundary failed".to_string());
                    }
                    if shell.drafts_hydrated && shell.settings_state.onboarding.open {
                        return Err("fixture onboarding is still open".to_string());
                    }
                    if let Some(error) = &shell.project_open_error {
                        return Err(format!("workspace restoration failed: {error}"));
                    }
                    let project = shell.workspace.active_project().and_then(|project| project.server_project_id);
                    let tree_ready = shell.active_workspace_scope(cx).is_some_and(|scope| {
                        matches!(shell.workspace_store.read(cx).trees().get(&scope), Some(WorkspaceTreeState::Ready(_)))
                    });
                    let content_submitted = shell.metrics.launch_snapshot().milestones.iter().any(|mark| mark.name == "first_workspace_content_callback_ms");
                    Ok(shell.startup_metadata_applied && shell.drafts_hydrated
                        && shell.startup_workspace_resolved && project == expected
                        && tree_ready && content_submitted)
                });
                match observation {
                    Ok(Ok(true)) => { ready = true; break; }
                    Ok(Ok(false)) => {}
                    Ok(Err(error)) => { failure = Some(error); break; }
                    Err(_) => { failure = Some("startup fixture window closed".into()); break; }
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            if !ready && failure.is_none() {
                failure = Some("workspace restoration exceeded 60 seconds".into());
            }
            let _ = window_handle.update(cx, |_view, window, app| {
                let metadata = window_metadata(&*perf, window);
                let _ = shell.update(app, |shell, cx| {
                    let project = shell.workspace.active_project().and_then(|project| project.server_project_id);
                    let active_surface = shell.active_surface_tab().map(|tab| tab.kind.clone());
                    let mut report: serde_json::Value = serde_json::from_str(&shell.privacy_safe_diagnostic_export(cx)).expect("diagnostic export is JSON");
                    report["performance_scenario"] = serde_json::json!({
                        "name":"startup-workspace", "method":"ordinary recent-workspace and native project-layout restoration; no URL handoff, artificial redraw or navigation",
                        "fixture_prepared":ready, "expected_project_id":expected, "observed_project_id":project,
                        "active_surface":active_surface, "window":metadata, "cases":[],
                        "prepare_ms":perf.now().saturating_duration_since(started).as_secs_f64()*1_000.0,
                        "error":failure, "passed":ready && failure.is_none(),
                    });
                    match perf.write(&report_path, &serde_json::to_string_pretty(&report).expect("startup report is serializable")) {
                        Ok(()) => tracing::info!(target:"chro_perf", path=%report_path.display(), "startup performance report written"),
                        Err(error) => tracing::error!(target:"chro_perf", %error, "startup performance report failed"),
                    }
                    if exit_after_report { cx.quit(); }
                });
            });
        }).detach();
    }

    /// Selects the focused pane's next tab every `CHRO_PERF_TAB_INTERVAL_MS`
    /// (default 800), `CHRO_PERF_TAB_SWITCHES` times (default 6), and reports
    /// the frames drawn. An outside recorder can watch the selection move.
    pub(super) fn start_tab_switch_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let setting = |key: &str, default: u64, range: std::ops::RangeInclusive<u64>| {
            perf.setting(key)
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(default)
                .clamp(*range.start(), *range.end())
        };
        let interval =
            Duration::from_millis(setting("CHRO_PERF_TAB_INTERVAL_MS", 800, 100..=5_000));
        let switches = setting("CHRO_PERF_TAB_SWITCHES", 6, 1..=100);
        let exit = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let started = perf.now();
            let mut failure = None;
            loop {
                let count = handle
                    .update(cx, |_, _, app| {
                        shell.read_with(app, |shell, _| shell.workspace.layout.focused_leaf().tabs.len())
                    })
                    .ok()
                    .and_then(Result::ok);
                match count {
                    Some(count) if count >= 2 => break,
                    Some(_) if perf.now().saturating_duration_since(started) < Duration::from_secs(60) => {}
                    Some(_) => {
                        failure = Some("tab-switch needs a pane with two or more tabs".to_string());
                        break;
                    }
                    None => {
                        failure = Some("window closed".to_string());
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let scene_before = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let mut selected = Vec::new();
            for _ in 0..switches {
                if failure.is_some() {
                    break;
                }
                let _ = handle.update(cx, |_, _, app| {
                    shell.update(app, |shell, cx| {
                        let leaf = shell.workspace.layout.focused_leaf();
                        let tabs = leaf.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
                        let pane = leaf.id;
                        if let Some(next) = crate::tab_shortcuts::select_tab(
                            &tabs,
                            leaf.active_tab_id,
                            crate::tab_shortcuts::TabSelection::Next,
                        ) {
                            selected.push(tabs.iter().position(|tab| *tab == next));
                            shell.activate_tab(pane, next, cx);
                        }
                    })
                });
                cx.background_executor().timer(interval).await;
            }
            let scene_after = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let report = serde_json::json!({
                "scenario": "tab-switch",
                "failure": failure,
                "selected": selected,
                "interval_ms": interval.as_millis() as u64,
                "frames": scene_after.frames.saturating_sub(scene_before.frames),
                "retained_frames": scene_after.retained_frames.saturating_sub(scene_before.retained_frames),
            });
            let _ = perf.write(&report_path, &serde_json::to_string_pretty(&report).unwrap());
            if exit {
                let _ = shell.update(cx, |_, cx| cx.quit());
            }
        })
        .detach();
    }

    /// Drag across the longest painted transcript segment with ordinary
    /// window events and report what the selection holds afterwards.
    pub(super) fn start_text_selection_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let task = perf
            .setting("CHRO_PERF_TASK_ID")
            .and_then(|value| value.parse::<TaskId>().ok());
        let focus_composer = perf.flag("CHRO_PERF_FOCUS_COMPOSER");
        let exit = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let started = perf.now();
            let mut failure = task.is_none().then(|| "text-selection requires CHRO_PERF_TASK_ID".to_string());
            while failure.is_none() && perf.now().saturating_duration_since(started) < Duration::from_secs(60) {
                let ready = handle.update(cx, |_, window, app| shell.update(app, |shell, cx| {
                    shell.resize_fixture_ready(task.unwrap(), 0, window, cx).map(|ready| ready && matches!(shell.conversation_model.read(cx).stream(task.unwrap()), Some(ConversationStreamState::Ready)))
                }));
                match ready { Ok(Ok(Ok(true))) => break, Ok(Ok(Ok(false))) => {}, Ok(Ok(Err(error))) => failure = Some(error), _ => failure = Some("window closed".into()) }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            let _ = handle.update(cx, |_, window, app| shell.update(app, |shell, cx| {
                window.activate_window();
                if focus_composer {
                    if let Some(input) = shell.active_surface_tab().and_then(|tab| shell.composers.get(&tab.id)) {
                        input.read(cx).focus_handle().focus(window, cx);
                    }
                }
            }));
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let scene_before = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let target = handle.update(cx, |_, _, app| shell.read_with(app, |shell, _| {
                let tab = shell.active_surface_tab()?.id;
                let segments = shell.conversation_views.selection_registry(tab).borrow().painted_segment_bounds();
                let count = segments.len();
                let (_, bounds, len) = segments.into_iter().filter(|(_, bounds, len)| *len > 20 && bounds.size.width > px(200.0)).max_by(|a, b| a.1.size.width.partial_cmp(&b.1.size.width).unwrap())?;
                Some((tab, bounds, len, count))
            })).ok().and_then(Result::ok).flatten();
            let mut drag = serde_json::Value::Null;
            if let Some((tab, bounds, len, painted_segments)) = target {
                let y = bounds.top() + px(8.0);
                let from = gpui::point(bounds.left() + px(4.0), y);
                let to = gpui::point(bounds.right() - px(4.0), y);
                let mut observations = Vec::new();
                let observe = |label: &str, shell: &ChroShell, app: &App| serde_json::json!({
                    "at": label,
                    "selection": format!("{:?}", shell.conversation_views.selection(tab)),
                    "selected_text": shell.conversation_selected_text(tab, app),
                    "pointer": [f32::from(shell.pointer_position.x), f32::from(shell.pointer_position.y)],
                    "painted_segments": shell.conversation_views.selection_registry(tab).borrow().painted_segment_bounds().len(),
                });
                if let Some(native) = perf.setting("CHRO_PERF_NATIVE_DRAG").map(PathBuf::from) {
                    // An outside driver posts real platform events and touches `<marker>.done`.
                    let _ = perf.write(&native, &format!("{} {} {} {}\n", f32::from(from.x), f32::from(from.y), f32::from(to.x), f32::from(to.y)));
                    let done = native.with_extension("done");
                    let waited = perf.now();
                    while !perf.exists(&done) && perf.now().saturating_duration_since(waited) < Duration::from_secs(30) { cx.background_executor().timer(Duration::from_millis(50)).await; }
                    let _ = handle.update(cx, |_, _, app| { if let Ok(value) = shell.read_with(app, |shell, app| observe("native", shell, app)) { observations.push(value); } });
                    let scene_after = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
                    let report = serde_json::json!({ "scenario": "text-selection", "native": true, "observations": observations, "frames": scene_after.frames.saturating_sub(scene_before.frames), "retained_frames": scene_after.retained_frames.saturating_sub(scene_before.retained_frames) });
                    let _ = perf.write(&report_path, &serde_json::to_string_pretty(&report).unwrap());
                    if exit { let _ = shell.update(cx, |_, cx| cx.quit()); }
                    return;
                }
                let _ = handle.update(cx, |_, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: Default::default() }), app);
                });
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let _ = handle.update(cx, |_, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseDown(MouseDownEvent { position: from, button: MouseButton::Left, click_count: 1, ..Default::default() }), app);
                    if let Ok(value) = shell.read_with(app, |shell, app| observe("down", shell, app)) { observations.push(value); }
                });
                for step in 1..=10 {
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    let position = gpui::point(from.x + (to.x - from.x) * (step as f32 / 10.0), y);
                    let _ = handle.update(cx, |_, window, app| {
                        window.dispatch_event(gpui::PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Default::default() }), app);
                    });
                }
                let _ = handle.update(cx, |_, _, app| { if let Ok(value) = shell.read_with(app, |shell, app| observe("dragged", shell, app)) { observations.push(value); } });
                let _ = handle.update(cx, |_, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseUp(MouseUpEvent { position: to, button: MouseButton::Left, click_count: 1, ..Default::default() }), app);
                    if let Ok(value) = shell.read_with(app, |shell, app| observe("up", shell, app)) { observations.push(value); }
                });
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let _ = handle.update(cx, |_, _, app| { if let Ok(value) = shell.read_with(app, |shell, app| observe("settled", shell, app)) { observations.push(value); } });
                if let Some(marker) = perf.setting("CHRO_PERF_READY_MARKER").map(PathBuf::from) {
                    let _ = perf.write(&marker, "selected\n");
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                }
                drag = serde_json::json!({ "from": [f32::from(from.x), f32::from(from.y)], "to": [f32::from(to.x), f32::from(to.y)], "segment_len": len, "painted_segments_before": painted_segments, "observations": observations });
            } else if failure.is_none() {
                failure = Some("no painted transcript segment wide enough to drag across".into());
            }
            let scene_after = handle.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
            let report = serde_json::json!({
                "scenario": "text-selection", "error": failure, "drag": drag,
                "frames": scene_after.frames.saturating_sub(scene_before.frames),
                "retained_frames": scene_after.retained_frames.saturating_sub(scene_before.retained_frames),
            });
            let _ = perf.write(&report_path, &serde_json::to_string_pretty(&report).unwrap());
            if exit { let _ = shell.update(cx, |_, cx| cx.quit()); }
        }).detach();
    }

    fn resize_fixture_ready(
        &mut self,
        task: TaskId,
        expected_markers: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let perf = self
            .performance
            .clone()
            .ok_or("no performance host runs this fixture")?;
        if !self.drafts_hydrated {
            return Ok(false);
        }
        if self.render_error_count != 0 {
            return Err("render boundary failed".into());
        }
        if self.settings_state.onboarding.open {
            return Err("fixture onboarding is still open".into());
        }
        if !self.active_surface_tab().is_some_and(
            |tab| matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task),
        ) {
            if let Some(title) = self
                .sessions
                .read(cx)
                .display_task(task)
                .map(|task| task.title)
            {
                self.open_session(task, title, cx);
            }
            return Ok(false);
        }
        let model = self.conversation_model.read(cx);
        if let Some(ConversationStreamState::Error(error)) = model.stream(task) {
            return Err(format!("conversation stream failed: {error}"));
        }
        if matches!(
            model.stream(task),
            Some(ConversationStreamState::HistoryLoadFailed)
        ) {
            return Err("conversation history failed".into());
        }
        let entries = model.entries(task);
        let markers: usize = entries
            .iter()
            .filter_map(|entry| entry.normalized())
            .map(|entry| entry.content.matches("fixture-text-").count())
            .sum();
        // Without synthetic markers, any recorded conversation will do: the
        // gesture then runs over real transcript content.
        let loaded = if expected_markers == 0 {
            !entries.is_empty()
        } else {
            markers >= expected_markers
        };
        let expected_entries = perf
            .setting("CHRO_PERF_MIN_ENTRIES")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if entries.len() < expected_entries
            || !loaded
            || self.api.conversation_history_initial_loading(task)
        {
            return Ok(false);
        }
        if self.workspace.chrome.left_dock.collapsed {
            self.toggle_left_dock(cx);
            return Ok(false);
        }
        if self.workspace.chrome.right_dock.collapsed
            || self.workspace.chrome.right_dock.active_panel != Some(RightDockPanel::FileTree)
        {
            self.select_right_panel(RightDockPanel::FileTree, window, cx);
            return Ok(false);
        }
        if perf.flag("CHRO_PERF_LARGE_FIXTURE") {
            if let Some(scope) = self.active_workspace_scope(cx) {
                if let backend_protocol::WorkspaceScope::Run(run) = scope {
                    if self.file_tree_run_all.insert(run) {
                        self.api.request_workspace_tree(scope, None, false);
                        cx.notify();
                    }
                }
                self.file_tree_expanded
                    .entry(scope)
                    .or_default()
                    .extend((0..64).map(|i| format!("package-{i:02}")));
                self.ensure_active_workspace_tree(false, cx);
            }
            let folds = self
                .sidebar_rows_cached(cx)
                .iter()
                .filter_map(|row| match row {
                    super::sidebar::SidebarRow::SessionFold {
                        key,
                        unfolded: false,
                        ..
                    } => Some(*key),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if !folds.is_empty() {
                for key in folds {
                    self.toggle_session_list_fold(key, cx);
                }
                return Ok(false);
            }
            let min_tasks = perf
                .setting("CHRO_PERF_MIN_TASKS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let min_rows = perf
                .setting("CHRO_PERF_MIN_TREE_ROWS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if self.sessions.read(cx).backend_tasks().len() < min_tasks
                || self
                    .active_workspace_scope(cx)
                    .is_none_or(|scope| self.file_tree_rows(scope, cx).len() < min_rows)
            {
                return Ok(false);
            }
        }
        let expected_live = perf
            .setting("CHRO_PERF_MIN_LIVE_TASKS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| self.session_activity(task, cx).is_busy())
            .count()
            < expected_live
        {
            return Ok(false);
        }
        let ready = self.active_workspace_scope(cx).is_some_and(|scope| {
            matches!(
                self.workspace_store.read(cx).trees().get(&scope),
                Some(WorkspaceTreeState::Ready(_))
            )
        });
        Ok(ready)
    }

    pub(super) fn start_resize_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let task = perf
            .setting("CHRO_PERF_TASK_ID")
            .and_then(|value| Uuid::parse_str(&value).ok())
            .map(TaskId);
        let expected_markers = perf
            .setting("CHRO_PERF_EXPECTED_MARKERS")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let events = perf
            .setting("CHRO_PERF_SCRIPT_FRAMES")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(240)
            .clamp(16, 1_000);
        let interval = Duration::from_micros(
            perf.setting("CHRO_PERF_EVENT_INTERVAL_US")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(8_333)
                .clamp(1_000, 100_000),
        );
        let exit_after_report = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let window_handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let mut failure = None;
            let mut cases = Vec::new();
            let mut metadata = serde_json::Value::Null;
            let mut prepared = false;
            let prepare_started = perf.now();
            if let Some(task) = task {
                while perf.now().saturating_duration_since(prepare_started) < Duration::from_secs(60) {
                    let ready = window_handle.update(cx, |_view, window, app| shell.update(app, |shell, cx| shell.resize_fixture_ready(task, expected_markers, window, cx)).ok());
                    match ready {
                        Ok(Some(Ok(true))) => { prepared = true; break; }
                        Ok(Some(Err(error))) => { failure = Some(error); break; }
                        Ok(Some(Ok(false))) => {}
                        _ => { failure = Some("fixture window closed".into()); break; }
                    }
                    cx.background_executor().timer(Duration::from_millis(50)).await;
                }
                if !prepared && failure.is_none() { failure = Some("fixture readiness exceeded 60 seconds".into()); }
            } else {
                failure = Some("resize scenario requires CHRO_PERF_TASK_ID".into());
            }
            let prepare_ms = perf.now().saturating_duration_since(prepare_started).as_secs_f64() * 1_000.0;
            if prepared {
                // Let ordinary dock transitions and the newly loaded content
                // reach their resting geometry before injecting the gesture.
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let _ = window_handle.update(cx, |_view, window, app| {
                    metadata = window_metadata(&*perf, window);
                    window.activate_window();
                    app.activate(true);
                    window.refresh();
                });
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
            if prepared {
                if let Some(marker) = perf.setting("CHRO_PERF_READY_MARKER").map(PathBuf::from) {
                    let _ = perf.write(&marker, &metadata.to_string());
                }
                let capture_settle = perf.setting("CHRO_PERF_CAPTURE_SETTLE_MS").and_then(|value| value.parse::<u64>().ok()).unwrap_or(0).min(2_000);
                cx.background_executor().timer(Duration::from_millis(capture_settle)).await;
            }
            for side in [DockSide::Left, DockSide::Right] {
                if failure.is_some() { break; }
                let label = match side { DockSide::Left => "resize-left", DockSide::Right => "resize-right" };
                let geometry = window_handle.update(cx, |_view, window, app| shell.update(app, |shell, _cx| {
                    let width = match side { DockSide::Left => shell.workspace.chrome.left_dock.width, DockSide::Right => shell.workspace.chrome.right_dock.width };
                    let x = match side { DockSide::Left => PANE_GAP + width, DockSide::Right => f32::from(window.viewport_size().width) - PANE_GAP - width };
                    (gpui::point(px(x), px((f32::from(window.viewport_size().height) + TOP_BAR_HEIGHT) / 2.0)), width)
                }).ok());
                let Ok(Some((origin, initial_width))) = geometry else { failure = Some("could not read dock geometry".into()); break; };
                let (tx, rx) = futures::channel::oneshot::channel();
                let _ = window_handle.update(cx, |_view, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseMove(MouseMoveEvent { position: origin, pressed_button: None, modifiers: Default::default() }), app);
                    window.on_next_frame(move |_, _| { let _ = tx.send(()); });
                    window.refresh();
                });
                let timeout = cx.background_executor().timer(Duration::from_secs(10));
                let _ = futures::future::select(Box::pin(rx), Box::pin(timeout)).await;
                let started = window_handle.update(cx, |_view, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseDown(MouseDownEvent { position: origin, button: MouseButton::Left, click_count: 1, ..Default::default() }), app);
                    shell.update(app, |shell, _cx| matches!(shell.resize_drag, Some(ResizeDrag::Dock { side: actual, .. }) if actual == side)).unwrap_or(false)
                });
                if !matches!(started, Ok(true)) { failure = Some(format!("{label}: pointer did not capture the dock handle")); break; }
                let render_phase_before = window_handle.update(cx, |_view, window, _app| window.render_phase_statistics()).unwrap_or_default();
                let started_at = perf.now();
                let start_unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                let mut max_delivery_lateness = Duration::ZERO;
                let mut max_width_delta = 0.0_f32;
                let mut active = true;
                for index in 0..events {
                    let due = started_at.saturating_add(interval * index as u32);
                    if let Some(delay) = Some(due.saturating_duration_since(perf.now())).filter(|delay| !delay.is_zero()) { cx.background_executor().timer(delay).await; }
                    max_delivery_lateness = max_delivery_lateness.max(perf.now().saturating_duration_since(due));
                    let offset = drag_offset(index, events, 120.0) * match side { DockSide::Left => 1.0, DockSide::Right => -1.0 };
                    let position = gpui::point(origin.x + px(offset), origin.y);
                    let updated = window_handle.update(cx, |_view, window, app| {
                        active &= window.is_window_active();
                        let _ = shell.update(app, |shell, _cx| shell.metrics.begin_input(label));
                        window.dispatch_event(gpui::PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Default::default() }), app);
                        shell.update(app, |shell, _cx| {
                            let width = match side { DockSide::Left => shell.workspace.chrome.left_dock.width, DockSide::Right => shell.workspace.chrome.right_dock.width };
                            (width - initial_width).abs()
                        }).ok()
                    });
                    match updated { Ok(Some(delta)) => max_width_delta = max_width_delta.max(delta), _ => { failure = Some("window closed during resize".into()); break; } }
                }
                let end_unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                let elapsed_ms = perf.now().saturating_duration_since(started_at).as_secs_f64() * 1_000.0;
                let (tx, rx) = futures::channel::oneshot::channel();
                let finished = window_handle.update(cx, |_view, window, app| {
                    window.dispatch_event(gpui::PlatformInput::MouseUp(MouseUpEvent { position: origin, button: MouseButton::Left, ..Default::default() }), app);
                    window.on_next_frame(move |_, _| { let _ = tx.send(()); });
                    window.refresh();
                    shell.update(app, |shell, _cx| {
                        let width = match side { DockSide::Left => shell.workspace.chrome.left_dock.width, DockSide::Right => shell.workspace.chrome.right_dock.width };
                        (width, shell.resize_drag.is_none())
                    }).ok()
                });
                let timeout = cx.background_executor().timer(Duration::from_secs(10));
                let _ = futures::future::select(Box::pin(rx), Box::pin(timeout)).await;
                let render_phase_after = window_handle.update(cx, |_view, window, _app| window.render_phase_statistics()).unwrap_or_default();
                let Ok(Some((final_width, released))) = finished else { failure = Some("window closed at resize release".into()); break; };
                if max_width_delta < 100.0 || (final_width - initial_width).abs() > 0.5 || !released {
                    failure = Some(format!("{label}: invalid resize geometry or release"));
                }
                if !active { failure = Some(format!("{label}: window lost activation")); }
                cases.push(serde_json::json!({"activity":label,"events":events,"interval_us":interval.as_micros(),"elapsed_ms":elapsed_ms,"start_unix_ms":start_unix_ms,"end_unix_ms":end_unix_ms,"max_delivery_lateness_ms":max_delivery_lateness.as_secs_f64()*1_000.0,"initial_width":initial_width,"final_width":final_width,"max_width_delta":max_width_delta,"active":active,"render_phases":render_phase_delta(render_phase_before, render_phase_after)}));
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
            let _ = shell.update(cx, |shell, cx| {
                let runtime = shell.metrics.runtime_snapshot();
                if failure.is_none() {
                    for activity in ["resize-left", "resize-right"] {
                        if runtime.frame_by_activity.get(activity).is_none_or(|samples| samples.count < 2)
                            || runtime.present_by_activity.get(activity).is_none_or(|samples| samples.count < 2)
                        {
                            failure = Some(format!("{activity}: insufficient native frames"));
                        }
                    }
                }
                let (observed_entries, observed_markers) = task.map(|task| {
                    let model = shell.conversation_model.read(cx);
                    let entries = model.entries(task);
                    (entries.len(), entries.iter().filter_map(|entry| entry.normalized()).map(|entry| entry.content.matches("fixture-text-").count()).sum::<usize>())
                }).unwrap_or_default();
                let passed = failure.is_none();
                let mut report: serde_json::Value = serde_json::from_str(&shell.privacy_safe_diagnostic_export(cx)).expect("diagnostic export is JSON");
                report["performance_scenario"] = serde_json::json!({"name":"resize-docks","method":"ordinary GPUI pointer dispatch to the owned window; full shell construction and native callback timing","fixture_prepared":prepared,"expected_text_markers":expected_markers,"observed_entries":observed_entries,"observed_text_markers":observed_markers,"prepare_ms":prepare_ms,"window":metadata,"cases":cases,"error":failure,"passed":passed});
                match perf.write(&report_path, &serde_json::to_string_pretty(&report).expect("performance report is serializable")) {
                    Ok(()) => tracing::info!(target:"chro_perf", path=%report_path.display(), "resize performance report written"),
                    Err(error) => tracing::error!(target:"chro_perf", %error, "resize performance report failed"),
                }
                if exit_after_report { cx.quit(); }
            });
        }).detach();
    }
}

/// One input of the sidebar scenario.
#[derive(Clone, Copy, Debug)]
enum SidebarInput {
    /// A trackpad wheel delta and whether it begins or ends its gesture.
    Wheel(Point<Pixels>, f32, gpui::TouchPhase),
    Pointer(Point<Pixels>),
    ToggleDock,
}

/// One input burst of the sidebar scenario: its label, event spacing and events.
struct SidebarGesture {
    activity: &'static str,
    interval: Duration,
    events: Vec<SidebarInput>,
}

/// How long the dwell gesture rests on each row: past the session preview's
/// open delay, so the preview and its data arrive while the row is hovered.
const SIDEBAR_DWELL: Duration = Duration::from_millis(700);
const SIDEBAR_DWELL_ROWS: usize = 10;
/// Pointer step of the dwell gesture, about one session row.
const SIDEBAR_DWELL_STEP: f32 = 31.0;
/// Pointer activities over a list that does not scroll: no row may change
/// height, or every row below it moves.
const SIDEBAR_STILL_ACTIVITIES: [&str; 2] = ["sidebar-hover", "sidebar-dwell"];

/// A trackpad scroll down the list and back, a pointer sweep over its rows,
/// a pointer resting on one row after another, and the dock closing and
/// opening. Each wheel event moves 24 pixels and the
/// sweep crosses a row every few events, so both repaint at input rate; each
/// dock toggle waits out its transition.
fn sidebar_gestures(
    bounds: Bounds<Pixels>,
    events: usize,
    interval: Duration,
) -> Vec<SidebarGesture> {
    let center = bounds.center();
    let half = events / 2;
    // Two gestures, up then down: the list may rest at either end, and a
    // gesture that starts against an edge only rubber-bands.
    let scroll = (0..events)
        .map(|index| {
            let (step, first, last) = if index < half {
                (24.0, 0, half - 1)
            } else {
                (-24.0, half, events - 1)
            };
            let phase = match index {
                index if index == first => gpui::TouchPhase::Started,
                index if index == last => gpui::TouchPhase::Ended,
                _ => gpui::TouchPhase::Moved,
            };
            SidebarInput::Wheel(center, step, phase)
        })
        .collect();
    let top = bounds.top() + px(8.0);
    let height = px((f32::from(bounds.size.height) - 16.0).max(1.0));
    let hover = (0..events)
        .map(|index| {
            let progress = drag_offset(index, events, 1.0);
            SidebarInput::Pointer(gpui::point(center.x, top + height * progress))
        })
        .collect();
    vec![
        SidebarGesture {
            activity: "sidebar-scroll",
            interval,
            events: scroll,
        },
        SidebarGesture {
            activity: "sidebar-hover",
            interval,
            events: hover,
        },
        SidebarGesture {
            activity: "sidebar-dwell",
            interval: SIDEBAR_DWELL,
            events: (0..SIDEBAR_DWELL_ROWS)
                .map(|row| {
                    SidebarInput::Pointer(gpui::point(
                        center.x,
                        top + px(SIDEBAR_DWELL_STEP * (row as f32 + 0.5)),
                    ))
                })
                .collect(),
        },
        SidebarGesture {
            activity: "sidebar-toggle",
            interval: Duration::from_millis(DOCK_VISIBILITY_MS + 220),
            events: vec![SidebarInput::ToggleDock; 6],
        },
    ]
}

impl ChroShell {
    /// `Ok(None)` once the sidebar is ready, otherwise what it still waits for.
    fn sidebar_fixture_pending(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Option<&'static str>, String> {
        if self.render_error_count != 0 {
            return Err("render boundary failed".into());
        }
        if self.settings_state.onboarding.open {
            return Err("fixture onboarding is still open".into());
        }
        if !self.drafts_hydrated {
            return Ok(Some("drafts"));
        }
        if !self.hydration.is_ready() {
            return Ok(Some("hydration"));
        }
        if self.workspace.chrome.left_dock.collapsed {
            self.toggle_left_dock(cx);
            return Ok(Some("left dock"));
        }
        if self.sidebar_list_state.viewport_bounds().size.height <= px(200.0) {
            return Ok(Some("sidebar layout"));
        }
        if self.sidebar_rows_cached(cx).len() < 20 {
            return Ok(Some("sidebar rows"));
        }
        Ok(None)
    }

    /// Scrolls the session list and sweeps the pointer over it with ordinary
    /// window events, then reports frame timing per gesture.
    pub(super) fn start_sidebar_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let events = perf
            .setting("CHRO_PERF_SCRIPT_FRAMES")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(240)
            .clamp(16, 2_000);
        let interval = Duration::from_micros(
            perf.setting("CHRO_PERF_EVENT_INTERVAL_US")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(8_333)
                .clamp(1_000, 100_000),
        );
        let exit_after_report = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let window_handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            let mut failure = None;
            let mut cases = Vec::new();
            let mut problems = Vec::new();
            let mut metadata = serde_json::Value::Null;
            let prepare_started = perf.now();
            let mut prepared = false;
            let mut pending = "window";
            while perf.now().saturating_duration_since(prepare_started) < Duration::from_secs(90) {
                let ready = window_handle.update(cx, |_view, _window, app| {
                    shell
                        .update(app, |shell, cx| shell.sidebar_fixture_pending(cx))
                        .ok()
                });
                match ready {
                    Ok(Some(Ok(None))) => {
                        prepared = true;
                        break;
                    }
                    Ok(Some(Err(error))) => {
                        failure = Some(error);
                        break;
                    }
                    Ok(Some(Ok(Some(waiting)))) => pending = waiting,
                    _ => {
                        failure = Some("fixture window closed".into());
                        break;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
            if !prepared && failure.is_none() {
                failure = Some(format!("sidebar readiness exceeded 90 seconds: {pending}"));
            }
            let prepare_ms = perf.now().saturating_duration_since(prepare_started).as_secs_f64() * 1_000.0;
            let mut rows = 0;
            let mut bounds = None;
            if prepared {
                cx.background_executor()
                    .timer(Duration::from_millis(1_000))
                    .await;
                let _ = window_handle.update(cx, |_view, window, app| {
                    metadata = window_metadata(&*perf, window);
                    window.activate_window();
                    app.activate(true);
                    let _ = shell.update(app, |shell, cx| {
                        rows = shell.sidebar_rows_cached(cx).len();
                        bounds = Some(shell.sidebar_list_state.viewport_bounds());
                    });
                    window.refresh();
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
            }
            // Unanswered notifications stay in Notification Center; a
            // dispatcher that does per-notification work on the main thread
            // shows up as slower gestures.
            let notifications = perf.setting("CHRO_PERF_NOTIFICATIONS")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0)
                .min(100);
            if prepared && notifications > 0 {
                let _ = shell.update(cx, |shell, cx| {
                    for index in 0..notifications {
                        shell.show_system_notification(crate::task_notifications::TaskNotification {
                            kind: crate::task_notifications::TaskNotificationKind::Completed,
                            title: "Chro performance check",
                            body: format!("Unanswered notification {}", index + 1),
                            target: crate::task_notifications::SessionNotificationTarget {
                                project_id: String::new(),
                                task_id: String::new(),
                                reveal: None,
                            },
                        }, cx);
                    }
                });
                cx.background_executor()
                    .timer(Duration::from_secs(3))
                    .await;
            }
            let gestures = bounds.map(|bounds| sidebar_gestures(bounds, events, interval));
            for gesture in gestures.into_iter().flatten() {
                if failure.is_some() {
                    break;
                }
                let label = gesture.activity;
                let _ = window_handle.update(cx, |_view, _window, app| {
                    let _ = shell.update(app, |shell, _cx| {
                        shell.performance_activity = Some(label);
                    });
                });
                let count = gesture.events.len();
                let render_phase_before = window_handle
                    .update(cx, |_view, window, _app| window.render_phase_statistics())
                    .unwrap_or_default();
                let started_at = perf.now();
                let start_unix_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let mut max_delivery_lateness = Duration::ZERO;
                let mut travel = (f32::MAX, f32::MIN);
                // Each row's measured height, per row snapshot: rows the
                // feed replaces mid-gesture may legitimately differ.
                let mut heights: Vec<Option<Pixels>> = Vec::new();
                let mut resized_rows = Vec::new();
                let mut rows_snapshot = None;
                let mut row_changes = 0;
                let mut late_events = Vec::new();
                let mut active = true;
                for (index, input) in gesture.events.into_iter().enumerate() {
                    let due = started_at.saturating_add(gesture.interval * index as u32);
                    if let Some(delay) = Some(due.saturating_duration_since(perf.now())).filter(|delay| !delay.is_zero()) {
                        cx.background_executor().timer(delay).await;
                    }
                    let lateness = perf.now().saturating_duration_since(due);
                    max_delivery_lateness = max_delivery_lateness.max(lateness);
                    if lateness > Duration::from_millis(50) {
                        late_events.push(serde_json::json!({
                            "index": index,
                            "lateness_ms": lateness.as_secs_f64() * 1_000.0,
                        }));
                    }
                    let event = match input {
                        SidebarInput::Wheel(position, step, touch_phase) => {
                            Some(gpui::PlatformInput::Scroll(ScrollEvent { source: gpui::ScrollSource::Pointer,
                                position,
                                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(step))),
                                modifiers: Default::default(),
                                touch_phase,
                                momentum_phase: Default::default(),
                            }))
                        }
                        SidebarInput::Pointer(position) => {
                            Some(gpui::PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: Default::default(),
                            }))
                        }
                        SidebarInput::ToggleDock => None,
                    };
                    let offset = window_handle.update(cx, |_view, window, app| {
                        active &= window.is_window_active();
                        shell
                            .update(app, |shell, cx| {
                                shell.metrics.begin_input(label);
                                if event.is_none() {
                                    shell.toggle_left_dock(cx);
                                }
                            })
                            .ok()?;
                        if let Some(event) = event {
                            window.dispatch_event(event, app);
                        }
                        shell
                            .update(app, |shell, cx| {
                                let list = &shell.sidebar_list_state;
                                (
                                    -f32::from(list.scroll_px_offset_for_scrollbar().y),
                                    list.measured_heights(0..list.item_count()),
                                    Rc::as_ptr(&shell.sidebar_rows_cached(cx)) as usize,
                                )
                            })
                            .ok()
                    });
                    match offset {
                        Ok(Some((offset, measured, rows))) => {
                            travel = (travel.0.min(offset), travel.1.max(offset));
                            if rows_snapshot.replace(rows).is_some_and(|previous| previous != rows) {
                                row_changes += 1;
                                heights.clear();
                            }
                            heights.resize(measured.len(), None);
                            for (row, (known, now)) in heights.iter_mut().zip(measured).enumerate() {
                                if let (Some(before), Some(after)) = (*known, now) {
                                    if before != after {
                                        resized_rows.push(serde_json::json!({
                                            "event": index,
                                            "row": row,
                                            "from": f32::from(before),
                                            "to": f32::from(after),
                                        }));
                                    }
                                }
                                *known = now.or(*known);
                            }
                        }
                        _ => {
                            failure = Some(format!("{label}: window closed"));
                            break;
                        }
                    }
                }
                let elapsed_ms = perf.now().saturating_duration_since(started_at).as_secs_f64() * 1_000.0;
                let end_unix_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let render_phase_after = window_handle
                    .update(cx, |_view, window, _app| window.render_phase_statistics())
                    .unwrap_or_default();
                let scroll_max = window_handle
                    .update(cx, |_view, _window, app| {
                        shell
                            .update(app, |shell, _cx| {
                                f32::from(shell.sidebar_list_state.max_offset_for_scrollbar().y)
                            })
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                if label == "sidebar-scroll" && travel.1 - travel.0 < scroll_max.min(100.0) * 0.5 {
                    problems.push(format!("{label}: the list did not scroll"));
                }
                if SIDEBAR_STILL_ACTIVITIES.contains(&label) && !resized_rows.is_empty() {
                    problems.push(format!("{label}: {} row height changes", resized_rows.len()));
                }
                cases.push(serde_json::json!({
                    "activity": label,
                    "events": count,
                    "interval_us": gesture.interval.as_micros(),
                    "elapsed_ms": elapsed_ms,
                    "start_unix_ms": start_unix_ms,
                    "end_unix_ms": end_unix_ms,
                    "max_delivery_lateness_ms": max_delivery_lateness.as_secs_f64() * 1_000.0,
                    "scroll_top_min": travel.0,
                    "scroll_top_max": travel.1,
                    "scroll_max": scroll_max,
                    "resized_rows": resized_rows,
                    "row_changes": row_changes,
                    "late_events": late_events,
                    "active": active,
                    "render_phases": render_phase_delta(render_phase_before, render_phase_after),
                }));
            }
            let _ = shell.update(cx, |shell, cx| {
                shell.performance_activity = None;
                let runtime = shell.metrics.runtime_snapshot();
                if failure.is_none() {
                    for activity in ["sidebar-scroll", "sidebar-hover", "sidebar-dwell", "sidebar-toggle"] {
                        if runtime
                            .frame_by_activity
                            .get(activity)
                            .is_none_or(|samples| samples.count < 2)
                        {
                            problems.push(format!("{activity}: insufficient native frames"));
                        }
                    }
                }
                failure = failure.or_else(|| (!problems.is_empty()).then(|| problems.join("; ")));
                let passed = failure.is_none();
                let mut report: serde_json::Value =
                    serde_json::from_str(&shell.privacy_safe_diagnostic_export(cx))
                        .expect("diagnostic export is JSON");
                report["performance_scenario"] = serde_json::json!({
                    "name": "sidebar",
                    "method": "ordinary GPUI wheel and pointer dispatch over the session list, and the dock toggle action",
                    "fixture_prepared": prepared,
                    "sidebar_rows": rows,
                    "notifications": notifications,
                    "prepare_ms": prepare_ms,
                    "window": metadata,
                    "cases": cases,
                    "error": failure,
                    "passed": passed,
                });
                match perf.write(
                    &report_path,
                    &serde_json::to_string_pretty(&report).expect("performance report is serializable"),
                ) {
                    Ok(()) => tracing::info!(target: "chro_perf", path = %report_path.display(), "sidebar performance report written"),
                    Err(error) => tracing::error!(target: "chro_perf", %error, "sidebar performance report failed"),
                }
                if exit_after_report {
                    cx.quit();
                }
            });
        })
        .detach();
    }
}

/// Edge states the edge scenario opens, in order (`CHRO_PERF_EDGE_STATES`
/// picks a subset). Each is held long enough for its entrance motion to
/// settle and its steady cost to show.
const EDGE_PERFORMANCE_STATES: [&str; 6] = [
    "collapsed",
    "toolbar",
    "list",
    "preview",
    "session",
    "collapsed",
];

impl ChroShell {
    /// Opens each edge state over the session `CHRO_PERF_TASK_ID` and
    /// reports, per state, how long the edge took to draw its first frame
    /// and what each following frame cost. The app is sent to the back
    /// first, because the edge hides while a Chro window is in front.
    pub(super) fn start_edge_performance_script(
        &mut self,
        perf: Rc<dyn crate::performance_host::PerformanceHost>,
        report_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let task = perf
            .setting("CHRO_PERF_TASK_ID")
            .and_then(|value| value.parse::<TaskId>().ok());
        let hold = Duration::from_millis(
            perf.setting("CHRO_PERF_EDGE_HOLD_MS")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(3_000)
                .clamp(500, 20_000),
        );
        let states = perf
            .setting("CHRO_PERF_EDGE_STATES")
            .map(|states| {
                states
                    .split(',')
                    .filter_map(|state| {
                        EDGE_PERFORMANCE_STATES
                            .into_iter()
                            .find(|known| *known == state)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| EDGE_PERFORMANCE_STATES.to_vec());
        let exit = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        cx.spawn(async move |shell, cx| {
            let started = perf.now();
            let mut failure = task.is_none().then(|| "edge requires CHRO_PERF_TASK_ID".to_string());
            let mut edge = None;
            while failure.is_none() && edge.is_none() {
                edge = perf
                    .auxiliary_window()
                    .and_then(|window| window.downcast::<ChroShell>())
                    .filter(|window| {
                        window
                            .read_with(cx, |shell, app| {
                                shell.drafts_hydrated
                                    && shell.edge.database_ready
                                    && shell.sessions.read(app).display_task(task.unwrap()).is_some()
                                    && shell.edge.input.is_some()
                            })
                            .unwrap_or(false)
                    });
                if edge.is_none() {
                    if perf.now().saturating_duration_since(started) > Duration::from_secs(60) {
                        failure = Some("edge window readiness exceeded 60 seconds".into());
                    }
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                }
            }
            perf.deactivate_app();
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let mut measured = Vec::new();
            for state in states {
                let Some(edge) = edge.filter(|_| failure.is_none()) else {
                    break;
                };
                let (first_tx, first_rx) = futures::channel::oneshot::channel();
                let before = edge.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
                let cpu_before = perf.thread_cpu_seconds();
                let process_before = perf.process_cpu_seconds();
                let opened = perf.now();
                let _ = edge.update(cx, |shell, window, cx| {
                    shell.edge_show_performance_state(state, task.unwrap(), cx);
                    window.on_next_frame(move |_, _| {
                        let _ = first_tx.send(());
                    });
                    window.refresh();
                });
                let first_frame_ms = match futures::future::select(
                    first_rx,
                    cx.background_executor().timer(hold),
                )
                .await
                {
                    futures::future::Either::Left((Ok(()), _)) => {
                        Some(perf.now().saturating_duration_since(opened).as_secs_f64() * 1_000.0)
                    }
                    _ => None,
                };
                let remaining = hold.saturating_sub(perf.now().saturating_duration_since(opened));
                cx.background_executor().timer(remaining).await;
                let seconds = perf.now().saturating_duration_since(opened).as_secs_f64();
                let after = edge.update(cx, |_, window, _| window.frame_statistics()).unwrap_or_default();
                let frames = after.frames.saturating_sub(before.frames);
                let visible = edge
                    .read_with(cx, |shell, _| shell.edge.can_paint())
                    .unwrap_or(false);
                measured.push(serde_json::json!({
                    "state": state,
                    "visible": visible,
                    "first_frame_ms": first_frame_ms,
                    "frames": frames,
                    "retained_frames": after.retained_frames.saturating_sub(before.retained_frames),
                    "fps": frames as f64 / seconds,
                    "work_ms_per_frame": (frames > 0).then(|| after.work_nanos.saturating_sub(before.work_nanos) as f64 / 1_000_000.0 / frames as f64),
                    "main_thread_cpu_pct": cpu_before.zip(perf.thread_cpu_seconds()).map(|(before, after)| 100.0 * (after - before) / seconds),
                    "process_cpu_pct": process_before.zip(perf.process_cpu_seconds()).map(|(before, after)| 100.0 * (after - before) / seconds),
                }));
            }
            let report = serde_json::json!({
                "scenario": "edge",
                "error": failure,
                "hold_ms": hold.as_millis() as u64,
                "states": measured,
            });
            let _ = perf.write(&report_path, &serde_json::to_string_pretty(&report).unwrap());
            if exit {
                let _ = shell.update(cx, |_, cx| cx.quit());
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_overview_is_real_workspace_content_without_a_selected_session() {
        assert!(workspace_content_ready(true, true, true, false));
        assert!(workspace_content_ready(true, true, false, true));
    }

    #[test]
    fn workspace_content_does_not_certify_old_metadata_or_a_missing_project() {
        assert!(!workspace_content_ready(false, true, true, true));
        assert!(!workspace_content_ready(true, false, true, true));
    }

    #[test]
    fn unmounted_overview_or_loading_session_is_not_real_workspace_content() {
        assert!(!workspace_content_ready(true, true, false, false));
    }

    #[test]
    fn sidebar_gestures_scroll_down_and_back_sweep_the_rows_and_toggle_the_dock() {
        let bounds = Bounds::new(
            gpui::point(px(10.0), px(100.0)),
            gpui::size(px(200.0), px(600.0)),
        );
        let gestures = sidebar_gestures(bounds, 20, Duration::from_millis(8));
        let activities = gestures
            .iter()
            .map(|gesture| gesture.activity)
            .collect::<Vec<_>>();
        assert_eq!(
            activities,
            [
                "sidebar-scroll",
                "sidebar-hover",
                "sidebar-dwell",
                "sidebar-toggle"
            ]
        );
        let wheel = gestures[0]
            .events
            .iter()
            .map(|input| match input {
                SidebarInput::Wheel(position, step, _) if bounds.contains(position) => *step,
                other => panic!("unexpected scroll input {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(wheel.iter().sum::<f32>(), 0.0);
        assert!(wheel[..10].iter().all(|step| *step == 24.0));
        let phases = gestures[0]
            .events
            .iter()
            .filter_map(|input| match input {
                SidebarInput::Wheel(_, _, gpui::TouchPhase::Started) => Some("started"),
                SidebarInput::Wheel(_, _, gpui::TouchPhase::Ended) => Some("ended"),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(phases, ["started", "ended", "started", "ended"]);
        let sweep = gestures[1]
            .events
            .iter()
            .map(|input| match input {
                SidebarInput::Pointer(position) if bounds.contains(position) => {
                    f32::from(position.y)
                }
                other => panic!("unexpected hover input {other:?}"),
            })
            .fold(0.0, f32::max);
        assert!(sweep > 600.0);
        let dwell = &gestures[2];
        assert!(dwell.interval > Duration::from_millis(320));
        assert!(dwell.events.iter().all(|input| matches!(
            input,
            SidebarInput::Pointer(position) if bounds.contains(position)
        )));
        let toggles = &gestures[3];
        assert_eq!(
            toggles.events.len() % 2,
            0,
            "the dock ends where it started"
        );
        assert!(toggles.interval > Duration::from_millis(DOCK_VISIBILITY_MS));
    }

    #[test]
    fn resize_trajectory_returns_to_its_original_width() {
        assert_eq!(drag_offset(0, 241, 120.0), 0.0);
        assert_eq!(drag_offset(120, 241, 120.0), 120.0);
        assert_eq!(drag_offset(240, 241, 120.0), 0.0);
        for index in 0..241 {
            assert!((0.0..=120.0).contains(&drag_offset(index, 241, 120.0)));
        }
    }
}
