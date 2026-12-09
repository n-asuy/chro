//! Coalesced derived-state work. Only immutable rope snapshots leave the UI
//! thread; a result must still belong to the current edit generation to publish.
use super::*;

impl NativeMarkdownEditor {
    pub(super) fn schedule_analysis(&mut self, cx: &mut Context<Self>) {
        let surface = &self.document.surface;
        if self.analysis_task.is_some()
            || (surface
                .session
                .change_markers
                .pending_job(&surface.session.buffer)
                .is_none()
                && surface.find_job().is_none())
        {
            return;
        }
        self.analysis_task = Some(cx.spawn(async move |editor, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let jobs = editor.update(cx, |editor, _| {
                    let surface = &editor.document.surface;
                    (
                        surface
                            .session
                            .change_markers
                            .pending_job(&surface.session.buffer),
                        surface.find_job(),
                    )
                });
                let Ok((markers, find)) = jobs else {
                    break;
                };
                if markers.is_none() && find.is_none() {
                    _ = editor.update(cx, |editor, _| editor.analysis_task = None);
                    break;
                }
                let (markers, find) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            markers.map(|job| job.compute()),
                            find.map(|job| job.compute()),
                        )
                    })
                    .await;
                if editor
                    .update(cx, |editor, cx| {
                        if let Some(result) = markers {
                            let paint_changed = result.paint_changed();
                            if editor
                                .document
                                .surface
                                .session
                                .change_markers
                                .accept(result)
                            {
                                editor.features.change_kinds = editor
                                    .document
                                    .surface
                                    .session
                                    .change_markers
                                    .line_kind_snapshot();
                                // Gutter colors do not affect row geometry. Resetting
                                // the list would allocate an item for every source
                                // line each time a background comparison completes.
                                if paint_changed {
                                    cx.notify();
                                }
                            }
                        }
                        if let Some(result) = find {
                            if editor.document.surface.accept_find(result) {
                                editor.publish_find(cx);
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}
