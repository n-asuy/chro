//! Icon metadata bridge, tolerant of servers and task schemas predating icons.
use super::*;
#[derive(Default)]
pub(super) struct IconState {
    values: HashMap<TaskId, String>,
    pending: HashMap<TaskId, String>,
    saving: HashMap<TaskId, String>,
    errors: HashMap<TaskId, String>,
}
impl SharedApiState {
    pub fn task_icon(&self, id: TaskId) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let state = &inner.conversation.session_icons;
        state
            .saving
            .get(&id)
            .or_else(|| state.values.get(&id))
            .cloned()
    }
    pub fn task_icon_error(&self, id: TaskId) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .session_icons
            .errors
            .get(&id)
            .cloned()
    }
    pub fn request_task_icon(&self, id: TaskId, icon: String) {
        let mut inner = self.inner.lock().unwrap();
        let state = &mut inner.conversation.session_icons;
        state.pending.insert(id, icon.clone());
        state.saving.insert(id, icon);
        state.errors.remove(&id);
    }
    pub(super) fn publish_task_icons(&self, tasks: &[Task]) {
        let values = tasks
            .iter()
            .filter_map(|task| task.icon.clone().map(|icon| (task.id, icon)))
            .collect();
        let mut inner = self.inner.lock().unwrap();
        if inner.conversation.session_icons.values != values {
            inner.conversation.session_icons.values = values;
            self.bump_ui_revision(&mut inner);
        }
    }
    pub(super) async fn flush_task_icons(&self, client: &crate::services::backend::Backend) {
        let pending = std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .conversation
                .session_icons
                .pending,
        );
        for (id, icon) in pending {
            let client = client.clone();
            let api = self.clone();
            rt::spawn(async move {
                let result = client.set_task_icon(id, Some(&icon)).await;
                let mut inner = api.inner.lock().unwrap();
                let state = &mut inner.conversation.session_icons;
                if state.saving.get(&id) != Some(&icon) {
                    return;
                }
                state.saving.remove(&id);
                match result {
                    Ok(value) => {
                        if let Some(icon) = value.icon.as_deref() {
                            state.values.insert(id, icon.to_owned());
                        }
                    }
                    Err(error) => {
                        state.errors.insert(id, error.to_string());
                    }
                }
                api.bump_ui_revision(&mut inner);
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_values_survive_and_pending_choices_win_stale_streams() {
        let (api, _feeds) = SharedApiState::new();
        let id = TaskId::from_uuid(Uuid::from_u128(1));
        let mut task: Task = serde_json::from_value(serde_json::json!({"id":id,"icon":"future-icon", "project_id":Uuid::nil(),"title":"Icons","status":"pending","worktree_deleted":false,"awaiting_input":false,"created_at":"2026-11-24T00:00:00Z","updated_at":"2026-11-24T00:00:00Z","sort_order":0})).unwrap();
        api.publish_tasks(vec![task.clone()]);
        assert_eq!(api.task_icon(id).as_deref(), Some("future-icon"));
        api.request_task_icon(id, "book".into());
        task.icon = Some("chat".into());
        api.publish_tasks(vec![task]);
        assert_eq!(api.task_icon(id).as_deref(), Some("book"));
    }
}
