//! App adapter for the task-scoped model owned by `chat-view`.

use super::super::*;

#[derive(Default)]
pub(in crate::shell) struct ConversationModel {
    inner: chat_view::ConversationModel<ConversationStreamState>,
    pub(super) journals: HashMap<TaskId, super::captures::Journal>,
    images_by_task: HashMap<TaskId, HashSet<String>>,
    images: HashSet<String>,
}

impl std::ops::Deref for ConversationModel {
    type Target = chat_view::ConversationModel<ConversationStreamState>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl ConversationModel {
    pub(in crate::shell) fn apply_feed(
        &mut self,
        mut entries: HashMap<TaskId, Arc<Vec<backend_protocol::DisplayEntry>>>,
        streams: crate::services::MapDelta<TaskId, ConversationStreamState>,
    ) -> Vec<TaskId> {
        let mut dirty = Vec::new();
        let mut changed = false;
        for (task, entries) in &mut entries {
            if self.journals.contains_key(task) || entries.iter().any(super::captures::is_browser) {
                let journal = self.journals.entry(*task).or_default();
                let state = journal.privacy_state();
                journal.update(entries, self.inner.entries(*task));
                if journal.privacy_state() != state {
                    dirty.push(*task)
                }
            }
            let images = image_paths(entries);
            if self.images_by_task.get(task) != Some(&images) {
                self.images_by_task.insert(*task, images);
                changed = true;
            }
        }
        self.inner.apply_feed(entries, streams);
        let previous_tasks = self.images_by_task.len();
        let empty = self.inner.snapshot(None);
        self.images_by_task
            .retain(|task, _| !Arc::ptr_eq(&self.inner.snapshot(Some(*task)), &empty));
        changed |= self.images_by_task.len() != previous_tasks;
        if changed {
            self.images = self.images_by_task.values().flatten().cloned().collect();
        }
        dirty
    }

    /// Drops the transcripts, and their images, of tasks the feed released.
    pub(in crate::shell) fn forget(&mut self, tasks: &[TaskId]) {
        if tasks.is_empty() {
            return;
        }
        self.inner.forget(tasks);
        for task in tasks {
            if let Some(journal) = self.journals.get_mut(task) {
                journal.release()
            }
        }
        let previous_tasks = self.images_by_task.len();
        self.images_by_task.retain(|task, _| !tasks.contains(task));
        if self.images_by_task.len() != previous_tasks {
            self.images = self.images_by_task.values().flatten().cloned().collect();
        }
    }
}

pub(in crate::shell) fn local_image_paths(model: &ConversationModel) -> &HashSet<String> {
    &model.images
}

impl ConversationModel {
    /// Whether the transcript of `task` shows any of `paths`.
    pub(in crate::shell) fn shows_any_image(&self, task: TaskId, paths: &HashSet<String>) -> bool {
        self.images_by_task
            .get(&task)
            .is_some_and(|images| !images.is_disjoint(paths))
    }
}

fn image_paths(entries: &[backend_protocol::DisplayEntry]) -> HashSet<String> {
    entries
        .iter()
        .filter_map(backend_protocol::DisplayEntry::normalized)
        .flat_map(|entry| {
            #[cfg(test)]
            IMAGE_PARSES.with(|count| count.set(count.get() + 1));
            parse_context_from_content(&entry.content).image_entries
        })
        .filter_map(|image| super::attached_image_path(&image.path))
        .collect()
}

#[cfg(test)]
thread_local! {
    static IMAGE_PARSES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths_drop_tasks_removed_from_the_inner_model() {
        let first = TaskId::from_uuid(Uuid::from_u128(1));
        let second = TaskId::from_uuid(Uuid::from_u128(2));
        let mut model = ConversationModel::default();
        let retained = transcript(2, "![kept](.chro-context/kept.png)");
        model.apply_feed(
            HashMap::from([
                (first, transcript(1, "![gone](.chro-context/gone.png)")),
                (second, retained.clone()),
            ]),
            HashMap::new(),
        );
        assert_eq!(local_image_paths(&model).len(), 2);

        // Resetting the transcript owner removes the first task. Stream
        // absence alone is not removal: unrelated feeds retain history.
        model.inner = Default::default();
        IMAGE_PARSES.with(|count| count.set(0));
        model.apply_feed(HashMap::from([(second, retained)]), HashMap::new());
        assert_eq!(model.images_by_task.len(), 1);
        assert_eq!(
            local_image_paths(&model),
            &HashSet::from([".chro-context/kept.png".into()])
        );
        assert_eq!(IMAGE_PARSES.with(Cell::get), 1);
    }

    #[test]
    fn unrelated_feeds_and_image_queries_do_not_reparse_transcripts() {
        let task = TaskId::from_uuid(Uuid::from_u128(1));
        let mut model = ConversationModel::default();
        model.apply_feed(
            HashMap::from([(task, transcript(1, "a long unchanged conversation"))]),
            HashMap::new(),
        );
        let _ = local_image_paths(&model);
        IMAGE_PARSES.with(|count| count.set(0));
        for _ in 0..100 {
            model.apply_feed(HashMap::new(), HashMap::new());
            let _ = local_image_paths(&model);
        }
        assert_eq!(IMAGE_PARSES.with(Cell::get), 0);
    }

    #[test]
    fn dirty_image_paths_replace_only_their_task_and_keep_shared_images() {
        let first = TaskId::from_uuid(Uuid::from_u128(1));
        let second = TaskId::from_uuid(Uuid::from_u128(2));
        let image = "![img.png](.chro-context/img.png)";
        let mut model = ConversationModel::default();
        model.apply_feed(
            HashMap::from([
                (first, transcript(1, image)),
                (second, transcript(2, image)),
            ]),
            HashMap::new(),
        );
        assert_eq!(local_image_paths(&model).len(), 1);
        model.apply_feed(HashMap::from([(first, Arc::default())]), HashMap::new());
        assert_eq!(local_image_paths(&model).len(), 1);
        model.apply_feed(HashMap::from([(second, Arc::default())]), HashMap::new());
        assert!(local_image_paths(&model).is_empty());
    }

    #[test]
    #[ignore = "explicit projection cost measurement; no timing assertions"]
    fn measure_image_projection_cost() {
        let task = TaskId::from_uuid(Uuid::from_u128(1));
        let content = format!(
            "{}\n![img.png](.chro-context/img.png)",
            "unchanged transcript text ".repeat(160)
        );
        let entries = (1..=64)
            .flat_map(|run| assistant_entries(run, &content))
            .collect::<Vec<_>>();
        let mut model = ConversationModel::default();
        model.apply_feed(
            HashMap::from([(task, Arc::new(entries.clone()))]),
            HashMap::new(),
        );
        let before = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(image_paths(&entries));
        }
        let scan_ms = before.elapsed().as_secs_f64() * 1_000.0 / 100.0;
        IMAGE_PARSES.with(|count| count.set(0));
        let after = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(local_image_paths(&model));
        }
        let cached_ms = after.elapsed().as_secs_f64() * 1_000.0 / 100.0;
        assert_eq!(IMAGE_PARSES.with(Cell::get), 0);
        println!("image_projection: entries=64 queries=100 scan_ms_per_query={scan_ms:.6} cached_ms_per_query={cached_ms:.6}");
    }

    fn transcript(run: u128, content: &str) -> Arc<Vec<backend_protocol::DisplayEntry>> {
        Arc::new(assistant_entries(run, content))
    }

    fn assistant_entries(run: u128, content: &str) -> Vec<backend_protocol::DisplayEntry> {
        backend_protocol::display_entries_from_log_document(
            backend_protocol::RunId::from_uuid(Uuid::from_u128(run)),
            &[serde_json::json!({
                "type": "NORMALIZED_ENTRY",
                "content": {"type": {"type": "assistant_message"}, "content": content}
            })],
        )
    }

    #[test]
    fn feed_merges_dirty_tasks_and_changed_streams() {
        let first = TaskId::from_uuid(Uuid::from_u128(1));
        let second = TaskId::from_uuid(Uuid::from_u128(2));
        let mut model = ConversationModel::default();

        model.apply_feed(
            HashMap::from([(first, transcript(1, "first"))]),
            HashMap::from([(first, Some(ConversationStreamState::Loading))]),
        );
        model.apply_feed(
            HashMap::from([(second, transcript(2, "second"))]),
            HashMap::from([(second, Some(ConversationStreamState::Ready))]),
        );

        assert_eq!(
            model
                .entries(first)
                .first()
                .and_then(|entry| entry.normalized())
                .map(|entry| entry.content.as_str()),
            Some("first")
        );
        assert_eq!(
            model
                .entries(second)
                .first()
                .and_then(|entry| entry.normalized())
                .map(|entry| entry.content.as_str()),
            Some("second")
        );
        assert_eq!(
            model.stream(first),
            Some(&ConversationStreamState::Loading),
            "a stream the feed does not name keeps its state"
        );
        assert!(matches!(
            model.stream(second),
            Some(ConversationStreamState::Ready)
        ));
    }

    #[test]
    fn transcript_snapshots_keep_identity_until_their_task_changes() {
        let first = TaskId::from_uuid(Uuid::from_u128(1));
        let second = TaskId::from_uuid(Uuid::from_u128(2));
        let mut model = ConversationModel::default();
        let empty = model.snapshot(Some(first));
        assert!(Arc::ptr_eq(&empty, &model.snapshot(Some(first))));
        model.apply_feed(
            HashMap::from([(first, transcript(1, "first"))]),
            HashMap::new(),
        );
        let original = model.snapshot(Some(first));
        model.apply_feed(
            HashMap::from([(second, transcript(2, "second"))]),
            HashMap::new(),
        );
        for _ in 0..1_000 {
            assert!(
                Arc::ptr_eq(&original, &model.snapshot(Some(first))),
                "unchanged UI frames must not clone transcript payloads"
            );
        }
        let mut replacement = original.as_ref().clone();
        Arc::make_mut(&mut replacement[0].wire)["future_metadata"] =
            serde_json::json!({"retained": true});
        model.apply_feed(
            HashMap::from([(first, Arc::new(replacement))]),
            HashMap::new(),
        );
        let changed = model.snapshot(Some(first));
        assert!(!Arc::ptr_eq(&original, &changed));
        assert_eq!(changed[0].wire["future_metadata"]["retained"], true);
        assert!(
            original[0].wire.get("future_metadata").is_none(),
            "existing snapshots remain immutable"
        );
        assert_eq!(model.all_entries().count(), 2);
    }

    #[test]
    fn prompt_sent_before_its_task_exists_projects_over_the_shared_empty_transcript() {
        let model = ConversationModel::default();
        let creating = model.snapshot(None);
        assert!(creating.is_empty());
        assert!(
            Arc::ptr_eq(&creating, &model.snapshot(None)),
            "a tab whose task is still being created reads one shared transcript"
        );
        let pending = assistant_entries(1, "pending prompt").remove(0);
        let mut cache = chat_view::ConversationProjection::default();
        let first = cache.project(creating.clone(), Some(pending.clone()));
        assert_eq!(first.as_slice(), std::slice::from_ref(&pending));
        for _ in 0..1_000 {
            assert!(
                Arc::ptr_eq(
                    &first,
                    &cache.project(model.snapshot(None), Some(pending.clone()))
                ),
                "unchanged frames while the task is created must not reallocate"
            );
        }
    }

    #[test]
    fn unchanged_optimistic_projection_retains_large_transcript_storage() {
        let source = Arc::new(assistant_entries(1, &"large output ".repeat(100_000)));
        let mut cache = chat_view::ConversationProjection::default();
        assert!(Arc::ptr_eq(&source, &cache.project(source.clone(), None)));
        let pending = assistant_entries(2, "pending").remove(0);
        let first = cache.project(source.clone(), Some(pending.clone()));
        assert_eq!(first.len(), source.len() + 1);
        for _ in 0..1_000 {
            assert!(
                Arc::ptr_eq(
                    &first,
                    &cache.project(source.clone(), Some(pending.clone()))
                ),
                "unchanged pending state must not clone large outputs every frame"
            );
        }
        let mut changed_pending = pending;
        Arc::make_mut(&mut changed_pending.wire)["future_metadata"] = serde_json::json!(1);
        let changed = cache.project(source.clone(), Some(changed_pending));
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(changed.last().unwrap().wire["future_metadata"], 1);
        assert!(Arc::ptr_eq(&source, &cache.project(source.clone(), None)));
        let replacement = Arc::new(assistant_entries(1, "replacement"));
        assert!(Arc::ptr_eq(
            &replacement,
            &cache.project(replacement.clone(), None)
        ));
    }
}
