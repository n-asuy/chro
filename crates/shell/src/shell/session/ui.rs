//! What the window's session views hold beside the session store: which
//! session is active, the open project tabs, the prompt queues and their
//! editors, send errors, the approval flows being answered and title editing.
//! None of it is session data; the store holds that.

use super::super::*;

#[derive(Default)]
pub(in crate::shell) struct SessionUi {
    pub(in crate::shell) active_task: Option<TaskId>,
    pub(in crate::shell) open_project_tabs: Vec<crate::open_projects::OpenProjectTab>,
    pub(in crate::shell) general_chat_pending: bool,
    pub(in crate::shell) prompt_queues: HashMap<PromptQueueKey, PromptQueueItem>,
    pub(in crate::shell) blocked_prompt_queues: HashSet<PromptQueueKey>,
    pub(in crate::shell) send_now_prompt_items: HashMap<Uuid, SendNowPromptItem>,
    pub(in crate::shell) prompt_errors: HashMap<TabId, String>,
    pub(in crate::shell) session_queue_ui: SessionQueueUi,
    pub(in crate::shell) approval_flows: HashMap<String, QuestionFlow>,
    pub(in crate::shell) approval_other_inputs: HashMap<String, Entity<PromptInput>>,
    pub(in crate::shell) approval_submitting: HashSet<String>,
    pub(in crate::shell) approval_collapsed: HashSet<String>,
    pub(in crate::shell) approval_completed: HashSet<String>,
    pub(in crate::shell) approval_errors: HashMap<String, String>,
    pub(in crate::shell) approval_question_heights: HashMap<(String, usize), f32>,
    pub(in crate::shell) approval_question_transitions: HashMap<String, ApprovalQuestionTransition>,
    pub(in crate::shell) approval_question_transition_generation: u64,
    pub(in crate::shell) approval_selection_transitions:
        HashMap<(String, usize), ApprovalSelectionBoundaryTransition>,
    pub(in crate::shell) approval_selection_transition_generation: u64,
    pub(in crate::shell) approval_control_geometries: HashMap<String, ApprovalRowGeometry>,
    pub(in crate::shell) approval_focus_subscriptions:
        HashMap<String, (FocusHandle, Vec<Subscription>)>,
    pub(in crate::shell) approval_row_geometries:
        HashMap<(String, usize, usize), ApprovalRowGeometry>,
    pub(in crate::shell) approval_hover_transitions:
        HashMap<(String, usize), ApprovalHoverTransition>,
    pub(in crate::shell) approval_hover_transition_generation: u64,
    pub(in crate::shell) title_edit_inputs: HashMap<TaskId, Entity<PromptInput>>,
    pub(in crate::shell) title_focus_out_subscriptions: HashMap<TaskId, Subscription>,
    pub(in crate::shell) title_editing: Option<TaskId>,
    /// Renames sent and not yet answered, by the title each asked for.
    pub(in crate::shell) title_saves: HashMap<TaskId, String>,
    pub(in crate::shell) title_save_errors: HashMap<TaskId, String>,
}
