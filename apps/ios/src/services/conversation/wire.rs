//! The wire shapes the desktop's conversation reads, and how a session's
//! conversation is assembled from them (desktop: use-conversation-history.ts).
use super::model::*;
use backend_protocol::PatchDocument;
use chrono::{DateTime, Utc};
use log_types::{ActionType, NormalizedEntry, NormalizedEntryError, NormalizedEntryType};
use serde_json::{json, Value};
use server_contract::operator::api::ApprovalList;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The desktop loads the newest three finished runs (plus the running one) and three more per page.
pub const HISTORY_PAGE: usize = 3;

/// One task run (`/streams/tasks/:task_id/runs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub id: String,
    pub status: String,
    pub created_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Why the turn ran (`server_contract::DELEGATION_REPORT_RUN`, ...).
    pub reason: Option<String>,
    pub target_branch: Option<String>,
    pub container_ref: Option<String>,
}

impl Run {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            status: value.get("status")?.as_str()?.to_owned(),
            created_at: value
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(parse_time),
            started_at: time(value, "started_at"),
            completed_at: time(value, "completed_at"),
            reason: opt_str(value, "run_reason"),
            target_branch: opt_str(value, "target_branch"),
            container_ref: opt_str(value, "container_ref"),
        })
    }

    pub fn is_active(&self) -> bool {
        self.status == "running" || self.status == "pending"
    }

    /// The run's prompt is what delegated sessions reported, not the user's words.
    pub fn is_delegation_report(&self) -> bool {
        self.reason.as_deref() == Some(server_contract::DELEGATION_REPORT_RUN)
    }

    /// None until the run has started, and for a finished run that recorded no end.
    pub fn time(&self) -> Option<RunTime> {
        let completed = self.completed_at.filter(|_| !self.is_active());
        (self.is_active() || completed.is_some()).then_some(())?;
        Some(RunTime {
            started: self.started_at?,
            completed,
        })
    }
}

/// Runs order as the desktop's pages do: by start, then id (a run id's text
/// orders as its bytes).
impl server_contract::WindowRow for Run {
    type Id = String;

    fn window_id(&self) -> String {
        self.id.clone()
    }

    fn window_time(&self) -> DateTime<Utc> {
        self.created_at.unwrap_or(DateTime::<Utc>::MIN_UTC)
    }
}

/// One task session (`/streams/tasks/:task_id/sessions`): its prompt is the turn's user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSession {
    pub id: String,
    pub run_id: Option<String>,
    pub prompt: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

impl TaskSession {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            run_id: opt_str(value, "task_run_id"),
            prompt: opt_str(value, "prompt"),
            created_at: value
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(parse_time),
        })
    }
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn time(value: &Value, key: &str) -> Option<DateTime<Utc>> {
    value.get(key).and_then(Value::as_str).and_then(parse_time)
}

pub fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The queue stream's document before its snapshot: the collection its
/// first `replace /session_queue` lands in.
pub fn queue_document() -> PatchDocument {
    PatchDocument::with_root(json!({"session_queue": {}}))
}

/// Queue order: `seq`, then arrival (orderSessionQueue).
pub fn queue(document: &PatchDocument) -> Vec<QueuedPrompt> {
    let mut rows: Vec<(f64, String, QueuedPrompt)> = document
        .collection("session_queue")
        .iter()
        .filter_map(|row| {
            Some((
                row.get("seq").and_then(Value::as_f64).unwrap_or(0.),
                opt_str(row, "created_at").unwrap_or_default(),
                QueuedPrompt {
                    id: row.get("id")?.as_str()?.to_owned(),
                    prompt: row.get("prompt")?.as_str()?.to_owned(),
                },
            ))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, _, item)| item).collect()
}

/// One run's log document as its patches built it: entries by index, approvals by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunLog {
    pub entries: BTreeMap<usize, Value>,
    pub approvals: BTreeMap<String, Value>,
    /// `{"finished":true}` arrived: the history is complete.
    finished: bool,
    /// What an earlier subscription read and the current replay has not replaced yet.
    stale_entries: HashSet<usize>,
    stale_approvals: HashSet<String>,
}

impl RunLog {
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// A new subscription replays the log from its beginning. What was read stays
    /// in place until the replay replaces it, so a log that is shown never shrinks.
    pub fn replay_starts(&mut self) {
        self.stale_entries = self.entries.keys().copied().collect();
        self.stale_approvals = self.approvals.keys().cloned().collect();
        self.finished = false;
    }

    /// The log ended. What the replay did not hold is not part of it, unless the
    /// replay held nothing: that erases no turn (shouldReplaceLiveEntriesWithReplay).
    pub fn finish(&mut self) {
        if self.stale_entries.len() < self.entries.len() {
            let stale = std::mem::take(&mut self.stale_entries);
            self.entries.retain(|k, _| !stale.contains(k));
        }
        let stale = std::mem::take(&mut self.stale_approvals);
        self.approvals.retain(|k, _| !stale.contains(k));
        self.stale_entries.clear();
        self.finished = true;
    }

    /// Applies one `JsonPatch` payload as the desktop's reducer does: each
    /// `add`, `replace` or `remove` of the entries, the approvals or one of
    /// their members lands on its own (a `replace` of a missing member adds
    /// it), and an operation that cannot land is dropped without holding back
    /// the ones after it. The log protocol sends whole members only, so a path
    /// inside a member is not followed.
    pub fn apply(&mut self, patch: &Value) {
        for operation in patch.as_array().into_iter().flatten() {
            let Some(path) = operation.get("path").and_then(Value::as_str) else {
                continue;
            };
            // What an `add` or `replace` sets; None for a `remove`.
            let value = match operation.get("op").and_then(Value::as_str) {
                Some("add" | "replace") => match operation.get("value") {
                    Some(value) => Some(value),
                    None => continue,
                },
                Some("remove") => None,
                _ => continue,
            };
            let tokens = pointer(path);
            match (tokens.first().map(String::as_str), tokens.len()) {
                (Some("entries"), 1) => {
                    self.entries.clear();
                    self.stale_entries.clear();
                    if let Some(Value::Array(items)) = value {
                        self.entries.extend(items.iter().cloned().enumerate());
                    }
                }
                (Some("entries"), 2) => {
                    let Ok(index) = tokens[1].parse::<usize>() else {
                        continue;
                    };
                    self.stale_entries.remove(&index);
                    match value {
                        Some(value) => self.entries.insert(index, value.clone()),
                        None => self.entries.remove(&index),
                    };
                }
                (Some("approvals"), 1) => {
                    self.stale_approvals.clear();
                    self.approvals = match value {
                        Some(Value::Object(map)) => {
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                        }
                        _ => BTreeMap::new(),
                    };
                }
                (Some("approvals"), 2) => {
                    let key = &tokens[1];
                    self.stale_approvals.remove(key);
                    match value {
                        Some(value) => self.approvals.insert(key.clone(), value.clone()),
                        None => self.approvals.remove(key),
                    };
                }
                _ => {}
            }
        }
    }

    /// The JSON size of the log, near enough to bound what the phone keeps.
    pub fn approximate_bytes(&self) -> usize {
        self.entries
            .values()
            .chain(self.approvals.values())
            .map(|v| v.to_string().len())
            .sum()
    }
}

/// RFC 6901: `~1` is `/` and `~0` is `~`.
fn pointer(path: &str) -> Vec<String> {
    path.strip_prefix('/')
        .map(|rest| {
            rest.split('/')
                .map(|t| t.replace("~1", "/").replace("~0", "~"))
                .collect()
        })
        .unwrap_or_default()
}

// Entries

/// One `{"type":"NORMALIZED_ENTRY","content":{…}}` value as a conversation entry.
pub fn entry(value: &Value, run_id: &str, index: usize) -> Option<Entry> {
    let content = if value.get("type").and_then(Value::as_str) == Some("NORMALIZED_ENTRY") {
        value.get("content")?
    } else {
        value
    };
    let kind = match serde_json::from_value::<NormalizedEntry>(content.clone()) {
        Ok(normalized)
            if matches!(&normalized.entry_type,
            NormalizedEntryType::ToolUse { action_type, .. }
                if matches!(action_type.as_ref(), ActionType::Unknown)) =>
        {
            unknown_tool(content)?
        }
        Ok(normalized) => kind_of(normalized)?,
        // A tool call whose action this phone does not know is still a tool call.
        Err(_) => unknown_tool(content)?,
    };
    Some(Entry {
        id: format!("{run_id}:stream-entry:{index}"),
        run_id: run_id.to_owned(),
        timestamp: content
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_time),
        kind,
    })
}

fn kind_of(entry: NormalizedEntry) -> Option<EntryKind> {
    let text = entry.content;
    Some(match entry.entry_type {
        NormalizedEntryType::UserMessage => EntryKind::User(text),
        NormalizedEntryType::AssistantMessage => EntryKind::Assistant(text),
        NormalizedEntryType::Thinking => EntryKind::Thinking(text),
        NormalizedEntryType::Loading => EntryKind::Loading(text),
        NormalizedEntryType::SystemMessage
        | NormalizedEntryType::UserFeedback { .. }
        | NormalizedEntryType::Unknown => EntryKind::System(text),
        NormalizedEntryType::ErrorMessage { error_type } => EntryKind::Error {
            text,
            kind: match error_type {
                NormalizedEntryError::SetupRequired => ErrorKind::SetupRequired,
                NormalizedEntryError::MalformedToolCall => ErrorKind::MalformedToolCall,
                NormalizedEntryError::ApiError => ErrorKind::ApiError,
                NormalizedEntryError::Other | NormalizedEntryError::Unknown => ErrorKind::Other,
            },
        },
        NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        } => EntryKind::Tool(Box::new(ToolUse {
            name: tool_name,
            action: *action_type,
            status,
            content: text,
        })),
        NormalizedEntryType::NextAction { .. } if !text.is_empty() => EntryKind::System(text),
        NormalizedEntryType::NextAction { .. } => return None,
    })
}

fn unknown_tool(content: &Value) -> Option<EntryKind> {
    let kind = content.get("type")?;
    if kind.get("type").and_then(Value::as_str) != Some("tool_use") {
        return None;
    }
    let action = kind.get("action_type");
    Some(EntryKind::Tool(Box::new(ToolUse {
        name: kind.get("tool_name")?.as_str()?.to_owned(),
        action: ActionType::Other {
            description: action
                .and_then(|a| a.get("description"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        },
        status: kind
            .get("status")
            .and_then(|s| serde_json::from_value(s.clone()).ok())
            .unwrap_or_default(),
        content: content
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })))
}

/// One run's turn: its task session's prompt, its log in index order, and while
/// the run is live the working sentinel the desktop appends (the server never
/// sends one). A run with a session prompt hides the log's own user messages;
/// the prompt is timed by its run's start.
pub fn run_entries(
    run: &Run,
    log: Option<&RunLog>,
    prompt: Option<&TaskSession>,
    is_live: bool,
) -> Vec<Entry> {
    let mut result = Vec::new();
    if let Some(session) = prompt {
        if let Some(text) = session.prompt.as_deref().filter(|t| !t.is_empty()) {
            result.push(Entry {
                id: format!("{}:synthetic-user-{}", run.id, session.id),
                run_id: run.id.clone(),
                timestamp: run.created_at,
                kind: if run.is_delegation_report() {
                    EntryKind::DelegationReport(text.to_owned())
                } else {
                    EntryKind::User(text.to_owned())
                },
            });
        }
    }
    if let Some(log) = log {
        let mut asked = question_times(log, &run.id);
        for (index, value) in &log.entries {
            let Some(mut entry) = entry(value, &run.id, *index) else {
                continue;
            };
            if !result.is_empty() && matches!(entry.kind, EntryKind::User(_)) {
                continue;
            }
            if let EntryKind::Tool(tool) = &entry.kind {
                entry.timestamp = entry.timestamp.or_else(|| asked_at(&mut asked, tool));
            }
            result.push(entry);
        }
        // The log does not say where an approval fell among its entries; the
        // conversation lists a turn's decisions together, in the order made.
        result.extend(settled_approvals(log, &run.id));
    }
    if is_live {
        result.push(Entry {
            id: format!("{}:loading", run.id),
            run_id: run.id.clone(),
            timestamp: None,
            kind: EntryKind::Loading(String::new()),
        });
    }
    result
}

/// The questions the run asked through the approval channel, oldest first,
/// with when each was asked.
fn question_times(log: &RunLog, run_id: &str) -> Vec<(Value, DateTime<Utc>)> {
    let mut asked: Vec<(Value, DateTime<Utc>)> = log
        .approvals
        .values()
        .filter(|approval| {
            approval.get("tool_name").and_then(Value::as_str) == Some(question::TOOL_NAME)
                && approval
                    .get("task_run_id")
                    .and_then(Value::as_str)
                    .is_none_or(|id| id == run_id)
        })
        .filter_map(|approval| {
            let questions = approval.pointer("/tool_input/questions")?.clone();
            let at = approval
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(parse_time)?;
            Some((questions, at))
        })
        .collect();
    asked.sort_by_key(|(_, at)| *at);
    asked
}

/// When an AskUserQuestion call was asked: the time of the approval that
/// carried its questions, each approval used once.
fn asked_at(asked: &mut Vec<(Value, DateTime<Utc>)>, tool: &ToolUse) -> Option<DateTime<Utc>> {
    let ActionType::Tool {
        tool_name,
        arguments: Some(arguments),
        ..
    } = &tool.action
    else {
        return None;
    };
    if tool_name != question::TOOL_NAME {
        return None;
    }
    let questions = arguments.get("questions")?;
    let n = asked.iter().position(|(asked, _)| asked == questions)?;
    Some(asked.remove(n).1)
}

/// The run's settled tool-call approvals as entries, oldest first. A question
/// is left out: its own tool call carries the answer.
fn settled_approvals(log: &RunLog, run_id: &str) -> Vec<Entry> {
    fn text<'a>(approval: &'a Value, key: &str) -> Option<&'a str> {
        approval.get(key).and_then(Value::as_str)
    }
    let mut settled: Vec<Entry> = log
        .approvals
        .iter()
        .filter(|(_, approval)| text(approval, "task_run_id").is_none_or(|id| id == run_id))
        .filter_map(|(key, approval)| {
            let verdict = match approval.pointer("/status/status").and_then(Value::as_str)? {
                "approved" => Verdict::Approved,
                "denied" => Verdict::Declined,
                "timed_out" => Verdict::TimedOut,
                _ => return None,
            };
            let tool = text(approval, "tool_name")?;
            let id = text(approval, "id").unwrap_or(key.as_str());
            let PendingApproval::Mcp { prompt, .. } =
                PendingApproval::parse(id.to_owned(), tool, approval.get("tool_input"))?
            else {
                return None;
            };
            let reason = approval
                .pointer("/status/reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned);
            Some(Entry {
                id: format!("{run_id}:approval:{id}"),
                run_id: run_id.to_owned(),
                timestamp: text(approval, "created_at").and_then(parse_time),
                kind: EntryKind::Approval(Box::new(SettledApproval {
                    prompt,
                    verdict,
                    reason,
                })),
            })
        })
        .collect();
    settled.sort_by_key(|entry| entry.timestamp);
    settled
}

/// The run whose log streams live: the running or pending active run, which
/// stays live until its log's `finished` even after the runs stream turns it
/// terminal (a cleanup race can publish the status first). A finished log is
/// not live again.
pub fn live_run(
    runs: &[Run],
    logs: &std::collections::HashMap<String, RunLog>,
    current: Option<&str>,
) -> Option<String> {
    let is_open = |id: &str| !logs.get(id).is_some_and(RunLog::is_finished);
    if let Some(running) = runs
        .iter()
        .find(|r| r.status == "running" && is_open(&r.id))
        .or_else(|| runs.iter().find(|r| r.is_active() && is_open(&r.id)))
    {
        return Some(running.id.clone());
    }
    let current = current?;
    (is_open(current) && runs.iter().any(|r| r.id == current)).then(|| current.to_owned())
}

/// The selected run: the running one, else the active one, else the newest (task-run-selection.ts).
pub fn selected(runs: &[Run]) -> Option<&Run> {
    runs.iter()
        .rev()
        .find(|r| r.status == "running")
        .or_else(|| runs.iter().rev().find(|r| r.is_active()))
        .or_else(|| runs.last())
}

/// Both the live log and the approval detail carry the request's matches.
pub fn approval_policy(request: &Value) -> Option<Box<ApprovalPolicy>> {
    request
        .get("rule_matches")?
        .as_array()?
        .iter()
        .find_map(|rule| serde_json::from_value(rule.clone()).ok())
}

/// The pending AskUserQuestion, MCP approval or command approval of `run_id`, in that order.
pub fn pending_approval(log: Option<&RunLog>, run_id: &str) -> Option<WaitingApproval> {
    let text =
        |approval: &Value, key: &str| approval.get(key).and_then(Value::as_str).map(str::to_owned);
    log?.approvals
        .iter()
        .filter(|(_, approval)| {
            text(approval, "task_run_id").is_none_or(|id| id == run_id)
                && approval.pointer("/status/status").and_then(Value::as_str) == Some("pending")
        })
        .filter_map(|(key, approval)| {
            let tool = text(approval, "tool_name")?;
            let id = text(approval, "id").unwrap_or_else(|| key.clone());
            let mut pending = PendingApproval::parse(id, &tool, approval.get("tool_input"))?;
            if let PendingApproval::Mcp { prompt, .. } = &mut pending {
                prompt.policy = approval_policy(approval);
            }
            let waiting = WaitingApproval {
                approval: pending,
                requested_at: text(approval, "created_at").and_then(|at| at.parse().ok()),
                timeout_at: text(approval, "timeout_at").and_then(|at| at.parse().ok()),
            };
            Some((PendingApproval::rank(&tool), waiting))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, waiting)| waiting)
}

/// The approval each waiting session asks first, by session id.
pub fn waiting_approvals(list: ApprovalList) -> HashMap<String, WaitingApproval> {
    let mut views = list.approvals;
    views.sort_by_key(|view| (PendingApproval::rank(&view.tool), view.requested_at));
    let mut waiting = HashMap::new();
    for view in views {
        let Some(session) = view.session else {
            continue;
        };
        let Some(approval) = PendingApproval::parse(view.id, &view.tool, view.input.as_ref())
        else {
            continue;
        };
        waiting
            .entry(session.id.to_string())
            .or_insert(WaitingApproval {
                approval,
                requested_at: view.requested_at,
                timeout_at: view.timeout_at,
            });
    }
    waiting
}

/// `POST /v1/approvals/:id/respond` (single-agent-session.tsx, mcp-approval-mapping.ts).
pub fn respond_body(response: &ApprovalResponse) -> server_contract::operator::api::Respond {
    use server_contract::operator::api::{Decision, Respond};
    match response {
        ApprovalResponse::Answered(pairs) => {
            let mut answers = BTreeMap::new();
            for pair in pairs {
                answers
                    .entry(pair.question.clone())
                    .or_insert_with(|| pair.answer.clone());
            }
            Respond {
                decision: Decision::Approve,
                reason: None,
                answers,
            }
        }
        ApprovalResponse::Skipped => Respond {
            decision: Decision::Deny,
            reason: Some(question::SKIPPED_MESSAGE.to_owned()),
            answers: BTreeMap::new(),
        },
        ApprovalResponse::Mcp(decision) => Respond {
            decision: if decision.approves() {
                Decision::Approve
            } else {
                Decision::Deny
            },
            reason: None,
            answers: BTreeMap::from([("decision".to_owned(), decision.wire().to_owned())]),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::ToolStatus;
    use serde_json::json;

    fn normalized(kind: Value, content: &str) -> Value {
        json!({"type": "NORMALIZED_ENTRY", "content": {"type": kind, "content": content, "timestamp": "2026-12-04T10:00:00Z"}})
    }

    #[test]
    fn runs_sort_by_start_and_the_queue_by_seq() {
        let rows = [
            json!({"id": "b", "status": "completed", "created_at": "2026-12-04T10:00:02Z"}),
            json!({"id": "a", "status": "running", "created_at": "2026-12-04T10:00:01Z", "container_ref": "/w"}),
            json!({"status": "x"}),
        ];
        let window = server_contract::RunWindow::from_snapshot(
            rows.iter().filter_map(Run::parse).collect(),
            false,
        );
        let runs: Vec<Run> = window.rows().iter().rev().cloned().collect();
        assert_eq!(
            runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(runs[0].is_active());
        assert_eq!(selected(&runs).unwrap().id, "a");
        let queue = queue(&PatchDocument::with_root(json!({"session_queue": {
            "2": {"id": "2", "prompt": "two", "seq": 2},
            "1": {"id": "1", "prompt": "one", "seq": 1}
        }})));
        assert_eq!(queue[0].prompt, "one");
    }

    #[test]
    fn a_run_says_how_long_it_worked_and_whether_it_delivers_reports() {
        let run = |extra: Value| {
            let mut row = json!({"id": "r", "status": "completed",
                "created_at": "2026-12-04T10:00:00Z", "started_at": "2026-12-04T10:00:01Z",
                "completed_at": "2026-12-04T10:07:57Z", "run_reason": "follow-up"});
            for (key, value) in extra.as_object().unwrap() {
                row[key] = value.clone();
            }
            Run::parse(&row).unwrap()
        };
        let prompt = TaskSession::parse(
            &json!({"id": "s", "task_run_id": "r", "prompt": "All 2 tasks you delegated have finished."}),
        )
        .unwrap();
        let first = |run: &Run| run_entries(run, None, Some(&prompt), false)[0].kind.clone();

        let finished = run(json!({}));
        let worked = finished.time().unwrap().worked().unwrap();
        assert_eq!(worked.num_seconds(), 476);
        assert!(
            matches!(first(&finished), EntryKind::User(_)),
            "the words of a prompt never make it a report"
        );
        assert!(matches!(
            first(&run(json!({"run_reason": "delegation-report"}))),
            EntryKind::DelegationReport(_)
        ));

        let live = run(json!({"status": "running", "completed_at": null}))
            .time()
            .unwrap();
        assert_eq!(live.worked(), None);
        let now = parse_time("2026-12-04T10:01:55Z").unwrap();
        assert_eq!(live.working(now).unwrap().num_seconds(), 114);
        assert_eq!(run(json!({"completed_at": null})).time(), None);
        assert_eq!(run(json!({"started_at": null})).time(), None);
    }

    #[test]
    fn a_log_operation_that_cannot_land_is_dropped_on_its_own() {
        let mut log = RunLog::default();
        log.apply(&json!([{"op": "add", "path": "/entries/0", "value": "a"}]));
        log.apply(&json!([
            {"op": "move", "from": "/entries/0", "path": "/entries"},
            {"op": "add", "path": "/entries/3"},
            {"op": "replace", "path": "/entries/1", "value": "b"},
            {"op": "remove", "path": "/approvals/missing"},
            {"op": "add", "path": "/approvals/x", "value": {"id": "x"}}
        ]));
        assert_eq!(
            log.entries.into_iter().collect::<Vec<_>>(),
            [(0, json!("a")), (1, json!("b"))]
        );
        assert_eq!(log.approvals.keys().collect::<Vec<_>>(), ["x"]);
    }

    #[test]
    fn a_replay_keeps_what_was_shown_until_it_replaces_it() {
        let mut log = RunLog::default();
        log.apply(&json!([
            {"op": "add", "path": "/entries/0", "value": "a"},
            {"op": "add", "path": "/entries/1", "value": "b"},
            {"op": "add", "path": "/approvals/x", "value": {"id": "x"}}
        ]));
        log.replay_starts();
        log.apply(&json!([{"op": "replace", "path": "/entries/0", "value": "A"}]));
        assert_eq!(
            log.entries.len(),
            2,
            "nothing shrinks while the replay runs"
        );
        log.finish();
        assert_eq!(
            log.entries.into_iter().collect::<Vec<_>>(),
            [(0, json!("A"))]
        );
        assert!(log.approvals.is_empty());

        // An empty replay erases no turn.
        let mut log = RunLog::default();
        log.apply(&json!([{"op": "add", "path": "/entries/0", "value": "a"}]));
        log.replay_starts();
        log.finish();
        assert_eq!(log.entries.len(), 1);
        assert!(log.is_finished());
    }

    #[test]
    fn entries_decode_every_kind_and_unknown_tool_actions() {
        let run = Run {
            id: "r".into(),
            status: "running".into(),
            created_at: parse_time("2026-12-04T09:59:00Z"),
            started_at: None,
            completed_at: None,
            reason: None,
            target_branch: None,
            container_ref: None,
        };
        let mut log = RunLog::default();
        log.apply(&json!([{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "user_message"}), "hidden by the session prompt"),
            normalized(json!({"type": "thinking"}), "**Plan** the work"),
            normalized(json!({"type": "tool_use", "tool_name": "Bash",
                "action_type": {"action": "command_run", "command": "ls", "result": {"exit_status": {"type": "exit_code", "code": 1}, "output": "x"}},
                "status": {"status": "failed"}}), "ls"),
            normalized(json!({"type": "tool_use", "tool_name": "Teleport",
                "action_type": {"action": "teleport", "description": "beam"},
                "status": {"status": "success"}}), "beam"),
            normalized(json!({"type": "error_message", "error_type": {"type": "api_error"}}), "rate limited"),
            normalized(json!({"type": "next_action", "failed": false, "execution_processes": 1, "needs_setup": false}), ""),
            normalized(json!({"type": "assistant_message"}), "Done."),
            json!({"type": "STDOUT", "content": "noise"}),
        ]}]));
        let session = TaskSession {
            id: "ts".into(),
            run_id: Some("r".into()),
            prompt: Some("Do it".into()),
            created_at: None,
        };
        let entries = run_entries(&run, Some(&log), Some(&session), true);
        let kinds: Vec<_> = entries.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(kinds[0], EntryKind::User("Do it".into()));
        assert_eq!(entries[0].timestamp, run.created_at);
        assert_eq!(kinds[1], EntryKind::Thinking("**Plan** the work".into()));
        let EntryKind::Tool(bash) = &kinds[2] else {
            panic!("{:?}", kinds[2])
        };
        assert_eq!(bash.status, ToolStatus::Failed);
        let EntryKind::Tool(other) = &kinds[3] else {
            panic!()
        };
        assert_eq!(
            other.action,
            ActionType::Other {
                description: "beam".into()
            }
        );
        assert_eq!(
            kinds[4],
            EntryKind::Error {
                text: "rate limited".into(),
                kind: ErrorKind::ApiError
            }
        );
        assert_eq!(kinds[5], EntryKind::Assistant("Done.".into()));
        assert_eq!(kinds[6], EntryKind::Loading(String::new()));
        assert_eq!(entries.len(), 7);
        assert_eq!(entries[1].id, "r:stream-entry:1");
    }

    #[test]
    fn a_running_run_stays_live_until_its_log_finishes() {
        let run = |id: &str, status: &str| Run {
            id: id.into(),
            status: status.into(),
            created_at: None,
            started_at: None,
            completed_at: None,
            reason: None,
            target_branch: None,
            container_ref: None,
        };
        let mut logs = std::collections::HashMap::new();
        assert_eq!(
            live_run(&[run("p", "pending")], &logs, None).as_deref(),
            Some("p"),
            "a pending run already streams as live"
        );
        assert_eq!(
            live_run(&[run("p", "pending"), run("a", "running")], &logs, None).as_deref(),
            Some("a"),
            "a running run takes precedence over a pending one"
        );
        assert_eq!(
            live_run(&[run("a", "running")], &logs, None).as_deref(),
            Some("a")
        );
        // The runs stream turned it terminal before its log said so.
        assert_eq!(
            live_run(&[run("a", "completed")], &logs, Some("a")).as_deref(),
            Some("a")
        );
        let mut log = RunLog::default();
        log.finish();
        logs.insert("a".to_owned(), log);
        assert_eq!(live_run(&[run("a", "completed")], &logs, Some("a")), None);
    }

    #[test]
    fn approvals_prefer_questions_then_mcp_then_tools() {
        let mut log = RunLog::default();
        log.apply(&json!([{"op": "replace", "path": "/approvals", "value": {
            "a": {"id": "a", "status": {"status": "pending"}, "tool_name": "Bash", "tool_input": {"command": "rm"}},
            "b": {"id": "b", "status": {"status": "pending"}, "tool_name": "AskUserQuestion",
                  "timeout_at": "2026-12-23T10:52:00.123456Z",
                  "tool_input": {"questions": [{"question": "Which?", "header": "Pick", "options": [{"label": "A"}], "multiSelect": false}]}},
            "c": {"id": "c", "status": {"status": "approved"}, "tool_name": "AskUserQuestion"},
            "d": {"id": "d", "task_run_id": "other", "status": {"status": "pending"}, "tool_name": "Edit"}
        }}]));
        let asked = pending_approval(Some(&log), "r").unwrap();
        assert_eq!(
            asked.timeout_at.map(|at| at.timestamp()),
            Some(1_798_023_120),
            "the deadline arrives with the question"
        );
        let PendingApproval::Question {
            approval_id,
            questions,
        } = asked.approval
        else {
            panic!()
        };
        assert_eq!(approval_id, "b");
        assert_eq!(questions[0].name(), "Pick");
        log.apply(&json!([{"op": "remove", "path": "/approvals/b"}]));
        let PendingApproval::Mcp {
            approval_id,
            prompt,
        } = pending_approval(Some(&log), "r").unwrap().approval
        else {
            panic!()
        };
        assert_eq!(
            (approval_id.as_str(), prompt.message.as_str()),
            ("a", "Allow Bash?")
        );
    }

    #[test]
    fn settled_approvals_follow_the_runs_entries_in_the_order_made() {
        let run = Run {
            id: "r".into(),
            status: "completed".into(),
            created_at: None,
            started_at: None,
            completed_at: None,
            reason: None,
            target_branch: None,
            container_ref: None,
        };
        let questions = json!([{"question": "Where?", "header": "Registry", "options": []}]);
        let mut log = RunLog::default();
        log.apply(&json!([
            {"op": "replace", "path": "/entries", "value": [
                normalized(json!({"type": "assistant_message"}), "Pushing."),
                // As the agent's log records it: without a time of its own.
                {"type": "NORMALIZED_ENTRY", "content": {"content": "", "type": {
                    "type": "tool_use", "tool_name": "AskUserQuestion",
                    "action_type": {"action": "tool", "tool_name": "AskUserQuestion",
                                    "arguments": {"questions": questions}},
                    "status": {"status": "success"}}}},
                normalized(json!({"type": "assistant_message"}), "Pushed."),
            ]},
            {"op": "replace", "path": "/approvals", "value": {
                "push": {"id": "push", "status": {"status": "approved"}, "tool_name": "Bash",
                         "created_at": "2026-12-28T19:51:00Z", "tool_input": {"command": "git push"}},
                "db": {"id": "db", "status": {"status": "denied", "reason": " Use staging "},
                       "tool_name": "Bash", "created_at": "2026-12-28T19:50:00Z",
                       "tool_input": {"command": "psql prod"}},
                "ask": {"id": "ask", "status": {"status": "approved"}, "tool_name": "AskUserQuestion",
                        "created_at": "2026-12-28T19:52:00Z", "tool_input": {"questions": questions}},
                "wait": {"id": "wait", "status": {"status": "pending"}, "tool_name": "Bash",
                         "created_at": "2026-12-28T19:59:00Z"},
                "elsewhere": {"id": "elsewhere", "task_run_id": "other", "status": {"status": "approved"},
                              "tool_name": "Bash", "created_at": "2026-12-28T19:51:30Z"}
            }}
        ]));
        let entries = run_entries(&run, Some(&log), None, false);
        let shown: Vec<String> = entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::Assistant(text) => text.clone(),
                EntryKind::Tool(tool) => tool.name.clone(),
                EntryKind::Approval(settled) => format!(
                    "{:?} {} {:?}",
                    settled.verdict, settled.prompt.server, settled.reason
                ),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "Pushing.",
                "AskUserQuestion",
                "Pushed.",
                "Declined Bash Some(\"Use staging\")",
                "Approved Bash None",
            ],
            "the decisions follow the entries, oldest first; a pending one is not a decision"
        );
        assert_eq!(entries[4].id, "r:approval:push");
        assert_eq!(
            entries[1].timestamp,
            parse_time("2026-12-28T19:52:00Z"),
            "a question is timed by the approval that asked it"
        );
        assert_eq!(entries[0].timestamp, parse_time("2026-12-04T10:00:00Z"));
    }

    #[test]
    fn a_tool_card_names_the_first_policy_in_one_line() {
        let mut log = RunLog::default();
        let mut request = json!({"id": "a", "tool_name": "Bash", "status": {"status": "pending"}});
        assert_eq!(approval_policy(&request), None);
        request["rule_matches"] = json!([]);
        assert_eq!(approval_policy(&request), None);
        request["rule_matches"] = json!([
            {"title": "Protect\nproduction", "plugin_id": "acme.db"},
            {"title": "Check writes", "plugin_id": "acme.writes"}
        ]);
        log.approvals.insert("a".into(), request);
        let PendingApproval::Mcp { prompt, .. } =
            pending_approval(Some(&log), "r").unwrap().approval
        else {
            panic!()
        };
        let policy = prompt.policy.unwrap();
        assert_eq!(policy.label(false), "Policy: Protect production (acme.db)");
        assert_eq!(
            policy.label(true),
            "採否ルール: Protect production (acme.db)"
        );
    }

    #[test]
    fn each_waiting_session_shows_the_approval_it_asks_first() {
        let session = |n: u8| json!({"id": format!("{n}1111111-1111-1111-1111-111111111111"), "slug": null, "title": "S"});
        let approval = |id: &str, on: Value, tool: &str, input: Value, at: &str| {
            json!({
                "id": id, "session": on, "turn": "33333333-3333-3333-3333-333333333333",
                "tool": tool, "input": input, "status": "pending",
                "requested_at": at, "timeout_at": "2026-12-23T11:00:00Z"
            })
        };
        let ask =
            |text: &str| json!({"questions": [{"question": text, "options": [{"label": "A"}]}]});
        let list = serde_json::from_value(json!({"approvals": [
            approval("bash", session(1), "Bash", json!({"command": "ls"}), "2026-12-23T10:00:00Z"),
            approval("late", session(1), "AskUserQuestion", ask("Late?"), "2026-12-23T10:02:00Z"),
            approval("early", session(1), "AskUserQuestion", ask("Early?"), "2026-12-23T10:01:00Z"),
            approval("tool", session(2), "Bash", json!({"command": "ls"}), "2026-12-23T10:00:00Z"),
            approval("empty", session(3), "AskUserQuestion", json!({}), "2026-12-23T10:00:00Z"),
            approval("orphan", Value::Null, "Bash", json!({}), "2026-12-23T10:00:00Z"),
        ]}))
        .unwrap();
        let waiting = waiting_approvals(list);
        let asked = |n: u8| {
            waiting
                .get(&format!("{n}1111111-1111-1111-1111-111111111111"))
                .map(|w| w.approval.approval_id())
        };
        assert_eq!(
            (asked(1), asked(2), asked(3)),
            (Some("early"), Some("tool"), None)
        );
        assert_eq!(waiting.len(), 2);
        assert!(waiting.values().all(|w| w.timeout_at.is_some()));
    }

    #[test]
    fn responses_map_to_the_operator_body() {
        use server_contract::operator::api::Decision;
        let skipped = respond_body(&ApprovalResponse::Skipped);
        assert_eq!(skipped.decision, Decision::Deny);
        assert_eq!(skipped.reason.as_deref(), Some(question::SKIPPED_MESSAGE));
        let mcp = respond_body(&ApprovalResponse::Mcp(McpDecision::AllowSession));
        assert_eq!(mcp.decision, Decision::Approve);
        assert_eq!(mcp.answers["decision"], "allow_session");
        let answered = respond_body(&ApprovalResponse::Answered(vec![AnswerPair {
            question: "Which?".into(),
            answer: "A, B".into(),
        }]));
        assert_eq!(answered.answers["Which?"], "A, B");
    }
}
