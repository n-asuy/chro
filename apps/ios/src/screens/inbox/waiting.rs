//! What the Inbox's waiting sessions ask, what is entered for each, and the
//! answers on their way. The Inbox's rows and its answer sheet share it, so an
//! answer started in one continues in the other.
use crate::screens::session::question_flow::QuestionFlow;
use crate::screens::sessions::attention::{InboxItem, InboxSections, InboxState};
use crate::screens::sessions::store::Workspace;
use crate::services::conversation::{
    ApprovalResponse, ConversationService, McpDecision, PendingApproval, WaitingApproval,
};
use gpui::{Context, Task, WeakEntity};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How often the approvals are read again while sessions wait: a session that
/// asks its next question right after an answer may look unchanged in the list.
const REREAD: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(2);

pub struct WaitingApprovals {
    service: ConversationService,
    workspace: WeakEntity<Workspace>,
    /// By session id.
    approvals: HashMap<String, WaitingApproval>,
    /// By approval id.
    flows: HashMap<String, QuestionFlow>,
    decisions: HashMap<String, McpDecision>,
    responding: HashSet<String>,
    /// Sessions whose answer was delivered, until the list moves them on.
    answered: HashSet<String>,
    /// The sessions the running read covers; none while nothing is read.
    following: HashMap<String, InboxState>,
    read: Option<Task<()>>,
}

impl WaitingApprovals {
    pub fn new(service: ConversationService, workspace: WeakEntity<Workspace>) -> Self {
        Self {
            service,
            workspace,
            approvals: HashMap::new(),
            flows: HashMap::new(),
            decisions: HashMap::new(),
            responding: HashSet::new(),
            answered: HashSet::new(),
            following: HashMap::new(),
            read: None,
        }
    }

    /// Keeps the approvals of `sessions` current; an empty set stops reading.
    pub fn follow(&mut self, sessions: HashMap<String, InboxState>, cx: &mut Context<Self>) {
        if self.following == sessions {
            return;
        }
        self.approvals.retain(|id, _| sessions.contains_key(id));
        self.answered.retain(|id| sessions.contains_key(id));
        self.following = sessions;
        self.read_again(cx);
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.following.is_empty() {
            self.read = None;
            return;
        }
        let service = self.service.clone();
        self.read = Some(cx.spawn(async move |this, cx| loop {
            let wait = match service.waiting_approvals().await {
                Ok(approvals) => {
                    if this
                        .update(cx, |this, cx| this.receive(approvals, cx))
                        .is_err()
                    {
                        return;
                    }
                    REREAD
                }
                Err(_) => RETRY,
            };
            cx.background_executor().timer(wait).await;
        }));
    }

    fn receive(&mut self, approvals: HashMap<String, WaitingApproval>, cx: &mut Context<Self>) {
        let ids: HashSet<&str> = approvals
            .values()
            .map(|waiting| waiting.approval.approval_id())
            .collect();
        self.flows.retain(|id, _| ids.contains(id.as_str()));
        self.decisions.retain(|id, _| ids.contains(id.as_str()));
        for waiting in approvals.values() {
            if let PendingApproval::Question {
                approval_id,
                questions,
            } = &waiting.approval
            {
                self.flows
                    .entry(approval_id.clone())
                    .or_insert_with(|| QuestionFlow::new(questions.clone()));
            }
        }
        self.approvals = approvals;
        cx.notify();
    }

    pub fn sections(&self, mut items: Vec<InboxItem>) -> InboxSections {
        for item in &mut items {
            if item.state == InboxState::Running && self.approval(&item.id).is_some() {
                item.state = InboxState::Waiting;
            }
        }
        let mut sections = InboxSections::of(items);
        sections.waiting.retain(|item| !self.is_answered(&item.id));
        sections.waiting.sort_by_key(|item| {
            let timeout_at = self.approval(&item.id).and_then(|w| w.timeout_at);
            (timeout_at.is_none(), timeout_at)
        });
        sections
    }

    pub fn approval(&self, session_id: &str) -> Option<&WaitingApproval> {
        self.approvals.get(session_id)
    }

    /// The session's answer was delivered and it asks nothing else yet.
    pub fn is_answered(&self, session_id: &str) -> bool {
        self.answered.contains(session_id) && !self.approvals.contains_key(session_id)
    }

    pub fn flow(&self, approval_id: &str) -> Option<&QuestionFlow> {
        self.flows.get(approval_id)
    }

    pub fn decision(&self, approval_id: &str) -> Option<McpDecision> {
        self.decisions.get(approval_id).copied()
    }

    pub fn is_responding(&self, approval_id: &str) -> bool {
        self.responding.contains(approval_id)
    }

    /// Applies a step of the session's question; the last answer responds.
    pub fn step(
        &mut self,
        session_id: &str,
        change: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
        cx: &mut Context<Self>,
    ) {
        let Some(approval_id) = self.approval_id(session_id) else {
            return;
        };
        let Some(flow) = self.flows.get_mut(&approval_id) else {
            return;
        };
        let response = change(flow);
        cx.notify();
        if let Some(response) = response {
            self.respond(session_id, response, cx);
        }
    }

    pub fn decide(&mut self, approval_id: &str, decision: McpDecision, cx: &mut Context<Self>) {
        self.decisions.insert(approval_id.to_owned(), decision);
        cx.notify();
    }

    fn approval_id(&self, session_id: &str) -> Option<String> {
        self.approval(session_id)
            .map(|waiting| waiting.approval.approval_id().to_owned())
    }

    pub fn respond(
        &mut self,
        session_id: &str,
        response: ApprovalResponse,
        cx: &mut Context<Self>,
    ) {
        let Some(approval_id) = self.approval_id(session_id) else {
            return;
        };
        if !self.responding.insert(approval_id.clone()) {
            return;
        }
        cx.notify();
        let call = self.service.respond(&approval_id, &response);
        let session_id = session_id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.responding.remove(&approval_id);
                match result {
                    Ok(()) => {
                        if this.approval_id(&session_id).as_ref() == Some(&approval_id) {
                            this.approvals.remove(&session_id);
                        }
                        if this.following.contains_key(&session_id) {
                            this.answered.insert(session_id);
                        }
                    }
                    Err(error) => {
                        this.workspace
                            .update(cx, |workspace, cx| {
                                workspace.toast("Failed to respond", Some(error.message), cx)
                            })
                            .ok();
                    }
                }
                // The approval may be gone, or the session may ask the next one.
                this.read_again(cx);
            })
            .ok();
        })
        .detach();
    }
}
