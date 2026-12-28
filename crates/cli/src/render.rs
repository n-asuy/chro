//! Plain-text renderings for people. Programs read the JSON envelope instead,
//! so nothing here is a contract.

use std::fmt::Write;

use server_contract::operator::api::*;

use super::output::Human;

fn line(out: &mut String, label: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "  {label:<9}{value}");
}

fn optional(out: &mut String, label: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
        line(out, label, value);
    }
}

fn clip(text: &str, max: usize) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max {
        single
    } else {
        let mut clipped: String = single.chars().take(max.saturating_sub(1)).collect();
        clipped.push('…');
        clipped
    }
}

fn reference(session: &SessionRef) -> String {
    format!("{} \"{}\"", session.handle(), clip(&session.title, 40))
}

fn turn_line(turn: &TurnView) -> String {
    let handle = turn.slug.clone().unwrap_or_else(|| turn.id.to_string());
    format!(
        "{handle} {} since {}",
        turn.status,
        turn.started_at.format("%Y-%m-%d %H:%M")
    )
}

impl Human for StatusView {
    fn human(&self) -> String {
        let mut out = format!("chro {} at {}\n", self.version, self.url);
        line(&mut out, "contract", &self.contract_rev);
        line(
            &mut out,
            "runtime",
            format!("{} (pid {})", self.runtime_id, self.pid),
        );
        let caller = match &self.caller {
            CallerView::User => "user".to_string(),
            CallerView::Agent { session } => format!("agent of session {}", reference(session)),
        };
        line(&mut out, "caller", caller);
        out
    }
}

impl Human for ProjectView {
    fn human(&self) -> String {
        let mut out = format!(
            "{}  {}\n",
            self.slug.clone().unwrap_or_else(|| self.id.to_string()),
            self.name
        );
        line(&mut out, "path", &self.path);
        out
    }
}

impl Human for ProjectList {
    fn human(&self) -> String {
        if self.projects.is_empty() {
            return "no projects".into();
        }
        let mut out = String::new();
        for project in &self.projects {
            let _ = writeln!(
                out,
                "{:<10} {:<24} {}",
                project.slug.as_deref().unwrap_or("-"),
                clip(&project.name, 24),
                project.path
            );
        }
        out
    }
}

impl Human for SessionView {
    fn human(&self) -> String {
        let mut out = format!("{}  {}\n", self.handle(), self.title);
        let state = match &self.turn {
            Some(turn) if self.state != SessionState::Idle => {
                format!("{} (turn {})", self.state.as_str(), turn_line(turn))
            }
            _ => self.state.as_str().to_string(),
        };
        line(&mut out, "state", state);
        line(&mut out, "status", &self.status);
        line(
            &mut out,
            "project",
            format!("{} ({})", self.project.name, self.project.path),
        );
        optional(&mut out, "agent", self.agent.as_deref());
        optional(&mut out, "branch", self.branch.as_deref());
        optional(&mut out, "worktree", self.worktree.as_deref());
        if let Some(mode) = self.delegated_workspace {
            let access = match mode {
                DelegateWorkspace::Same => "shared (read-only)",
                DelegateWorkspace::SameEdit => "shared (edit)",
            };
            line(&mut out, "access", access);
        }
        optional(&mut out, "note", self.note.as_deref());
        optional(&mut out, "icon", self.icon.as_deref());
        optional(&mut out, "summary", self.summary.as_deref());
        for message in &self.queue {
            line(
                &mut out,
                "queued",
                format!("{}  {}", message.id, clip(&message.prompt, 60)),
            );
        }
        if let Some(parent) = &self.parent {
            line(&mut out, "parent", reference(parent));
        }
        if !self.children.is_empty() {
            let children: Vec<_> = self.children.iter().map(reference).collect();
            line(&mut out, "children", children.join(", "));
        }
        out
    }
}

impl Human for SessionList {
    fn human(&self) -> String {
        if self.sessions.is_empty() {
            return "no sessions".into();
        }
        let mut out = String::new();
        for session in &self.sessions {
            let detail = session
                .note
                .as_deref()
                .or(session.summary.as_deref())
                .map(|text| format!("  {}", clip(text, 60)))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "{:<15}{:<10} {}{}",
                session.state.as_str(),
                session.handle(),
                clip(&session.title, 50),
                detail
            );
        }
        out
    }
}

impl Human for SessionStarted {
    fn human(&self) -> String {
        match &self.turn {
            Some(turn) => format!(
                "started session {} (turn {})",
                reference(&self.session.as_ref()),
                turn.slug.clone().unwrap_or_else(|| turn.id.to_string())
            ),
            None => format!(
                "created session {} without starting it",
                reference(&self.session.as_ref())
            ),
        }
    }
}

impl Human for Forked {
    fn human(&self) -> String {
        let mut out = format!(
            "forked into session {} ({} context)",
            reference(&self.session.as_ref()),
            self.mode
        );
        if let Some(turn) = &self.turn {
            let _ = write!(
                out,
                ", turn {} started",
                turn.slug.clone().unwrap_or_else(|| turn.id.to_string())
            );
        }
        out
    }
}

impl Human for MessageAccepted {
    fn human(&self) -> String {
        match (&self.turn, self.position) {
            (Some(turn), _) => format!(
                "started turn {}",
                turn.slug.clone().unwrap_or_else(|| turn.id.to_string())
            ),
            (None, Some(position)) => {
                format!("queued at position {position}; it runs when the current turn ends")
            }
            (None, None) => "queued".into(),
        }
    }
}

impl Human for WaitOutcome {
    fn human(&self) -> String {
        match (&self.reason, &self.approval) {
            (WaitFor::Input, Some(approval)) => format!(
                "session {} is waiting on approval {} ({})",
                self.session.handle(),
                approval.id,
                approval.tool
            ),
            (WaitFor::Input, None) => {
                format!("session {} is waiting for input", self.session.handle())
            }
            _ => {
                let mut out = format!("session {} is idle", self.session.handle());
                if let Some(summary) = self.session.summary.as_deref() {
                    let _ = write!(out, ": {}", clip(summary, 100));
                }
                out
            }
        }
    }
}

impl Human for Entries {
    fn human(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let label = match entry.kind {
                EntryKind::User => "user".to_string(),
                EntryKind::Assistant => "assistant".to_string(),
                EntryKind::Error => "error".to_string(),
                EntryKind::Tool => format!(
                    "tool {}{}",
                    entry.tool.as_deref().unwrap_or("?"),
                    entry
                        .status
                        .as_deref()
                        .map(|s| format!(" {s}"))
                        .unwrap_or_default()
                ),
                EntryKind::TurnEnd => {
                    let _ = writeln!(
                        out,
                        "── turn {} {}",
                        entry.turn,
                        entry.status.as_deref().unwrap_or("ended")
                    );
                    continue;
                }
            };
            let _ = writeln!(out, "[{label}] {}", entry.text.trim_end());
        }
        if let Some(cursor) = &self.next_cursor {
            let _ = writeln!(out, "(next cursor {cursor})");
        }
        out
    }
}

impl Human for Transcript {
    fn human(&self) -> String {
        self.markdown.clone()
    }
}

impl Human for Refs {
    fn human(&self) -> String {
        if self.refs.is_empty() {
            return "no references".into();
        }
        let mut out = String::new();
        for r in &self.refs {
            let target = r
                .session
                .as_ref()
                .map(reference)
                .or_else(|| r.label.clone())
                .unwrap_or_default();
            let _ = writeln!(out, "{:<10}{target}", r.kind);
        }
        out
    }
}

impl Human for DiffView {
    fn human(&self) -> String {
        let mut out = format!(
            "{} → {} (base {})\n",
            self.branch,
            self.target_branch,
            &self.base_commit[..self.base_commit.len().min(10)]
        );
        if self.files.is_empty() {
            out.push_str("  no changes\n");
        }
        for file in &self.files {
            let _ = writeln!(
                out,
                "  +{:<5} -{:<5} {}",
                file.additions, file.deletions, file.path
            );
        }
        out
    }
}

impl Human for Merged {
    fn human(&self) -> String {
        format!(
            "merged into {} as {}",
            self.target_branch, self.merge_commit
        )
    }
}

impl Human for Rebased {
    fn human(&self) -> String {
        format!("rebased onto {}", self.onto)
    }
}

impl Human for ApprovalView {
    fn human(&self) -> String {
        let mut out = format!("{}  {} ({})\n", self.id, self.tool, self.status);
        if let Some(session) = &self.session {
            line(&mut out, "session", reference(session));
        }
        if let Some(at) = self.requested_at {
            line(&mut out, "asked", at.format("%Y-%m-%d %H:%M:%S"));
        }
        if let Some(input) = &self.input {
            let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
            out.push_str("  input\n");
            for row in pretty.lines() {
                let _ = writeln!(out, "    {row}");
            }
        }
        out
    }
}

impl Human for ApprovalList {
    fn human(&self) -> String {
        if self.approvals.is_empty() {
            return "no pending approvals".into();
        }
        let mut out = String::new();
        for approval in &self.approvals {
            let session = approval
                .session
                .as_ref()
                .map(SessionRef::handle)
                .unwrap_or_else(|| "-".into());
            let _ = writeln!(out, "{:<38} {:<10} {}", approval.id, session, approval.tool);
        }
        out
    }
}

impl Human for Responded {
    fn human(&self) -> String {
        format!("approval {}", self.status)
    }
}

// ----- automations ---------------------------------------------------------

fn schedule_label(schedule: &AutomationSchedule) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    match schedule {
        AutomationSchedule::Interval { minutes } if minutes % 60 == 0 => {
            format!("every {} h", minutes / 60)
        }
        AutomationSchedule::Interval { minutes } => format!("every {minutes} min"),
        AutomationSchedule::Daily { time } => format!("daily {time}"),
        AutomationSchedule::Weekdays { time } => format!("weekdays {time}"),
        AutomationSchedule::Weekly { weekday, time } => {
            format!("{} {time}", DAYS.get(*weekday as usize).unwrap_or(&"?"))
        }
        AutomationSchedule::Once { at } => format!("once {}", at.format("%Y-%m-%d %H:%M UTC")),
        AutomationSchedule::Custom { rrule } => rrule.clone(),
    }
}

fn automation_state(a: &AutomationView) -> String {
    if a.completed {
        "done".into()
    } else if !a.enabled {
        "paused".into()
    } else {
        a.next_run_at
            .map(|at| format!("next {}", at.format("%Y-%m-%d %H:%M UTC")))
            .unwrap_or_else(|| "-".into())
    }
}

fn short_id(id: &uuid::Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

impl Human for AutomationRunView {
    fn human(&self) -> String {
        let mut out = format!(
            "{}  {} ({}, {})\n",
            short_id(&self.id),
            self.outcome,
            self.trigger,
            self.scheduled_for.format("%Y-%m-%d %H:%M UTC")
        );
        if let Some(session) = &self.session {
            line(&mut out, "session", reference(session));
        }
        optional(&mut out, "detail", self.detail.as_deref());
        out
    }
}

impl Human for AutomationView {
    fn human(&self) -> String {
        let mut out = format!("{}  {}\n", short_id(&self.id), self.name);
        line(&mut out, "project", &self.project);
        line(
            &mut out,
            "schedule",
            format!("{} ({})", schedule_label(&self.schedule), self.timezone),
        );
        line(&mut out, "state", automation_state(self));
        if let Some(agent) = &self.agent.agent {
            line(&mut out, "agent", agent);
        }
        if let Some(session) = &self.session {
            line(&mut out, "session", reference(session));
        } else if !self.reuse_session {
            line(&mut out, "session", "new each run");
        }
        optional(&mut out, "precheck", self.precheck.as_deref());
        line(&mut out, "inbox", &self.notify);
        if let Some(run) = &self.last_run {
            line(
                &mut out,
                "last",
                format!(
                    "{} at {}",
                    run.outcome,
                    run.scheduled_for.format("%Y-%m-%d %H:%M UTC")
                ),
            );
        }
        line(&mut out, "prompt", clip(&self.prompt, 70));
        out
    }
}

impl Human for AutomationList {
    fn human(&self) -> String {
        if self.automations.is_empty() {
            return "no automations".into();
        }
        let mut out = String::new();
        for a in &self.automations {
            let last = a
                .last_run
                .as_ref()
                .map(|r| r.outcome.as_str())
                .unwrap_or("-");
            let _ = writeln!(
                out,
                "{}  {:<28} {:<18} {:<26} {}",
                short_id(&a.id),
                clip(&a.name, 28),
                clip(&schedule_label(&a.schedule), 18),
                automation_state(a),
                last
            );
        }
        out
    }
}

impl Human for AutomationDetail {
    fn human(&self) -> String {
        let mut out = self.automation.human();
        if !self.runs.is_empty() {
            out.push_str("  runs\n");
            for run in &self.runs {
                let _ = writeln!(
                    out,
                    "    {}  {:<17} {}",
                    run.scheduled_for.format("%Y-%m-%d %H:%M"),
                    run.outcome,
                    run.session
                        .as_ref()
                        .map(SessionRef::handle)
                        .unwrap_or_default()
                );
            }
        }
        out
    }
}

impl Human for AutomationRemoved {
    fn human(&self) -> String {
        format!("removed automation {}", short_id(&self.id))
    }
}

impl Human for CloudResultView {
    fn human(&self) -> String {
        let mut out = format!(
            "cloud result waiting in {} (turn {})\n",
            reference(&self.session),
            self.turn
        );
        let mut side = |label: &str, files: &[String]| {
            let _ = writeln!(out, "  {label} ({})", files.len());
            for file in files {
                let _ = writeln!(out, "    {file}");
            }
        };
        side("the cloud turn changed", &self.result_files);
        side("this computer changed", &self.local_files);
        out
    }
}

impl Human for CloudResolved {
    fn human(&self) -> String {
        let mut out = format!("{}\n", self.outcome);
        for path in &self.conflicts {
            line(&mut out, "conflict", path);
        }
        out
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

impl Human for DeletePlan {
    fn human(&self) -> String {
        let mut out = format!("deleting {} removes\n", reference(&self.session));
        if self.worktrees.is_empty() {
            out.push_str("  no worktree: none is only this session's\n");
        }
        for worktree in &self.worktrees {
            line(&mut out, "worktree", worktree);
        }
        if let Some(files) = self.uncommitted_files.filter(|files| *files > 0) {
            line(&mut out, "loses", format!("{files} uncommitted files"));
        }
        optional(&mut out, "keeps", self.branch.as_deref());
        out
    }
}

impl Human for SessionDeleted {
    fn human(&self) -> String {
        let mut out = format!("deleted {}\n", reference(&self.plan.session));
        for worktree in &self.plan.worktrees {
            line(&mut out, "removed", worktree);
        }
        optional(&mut out, "kept", self.plan.branch.as_deref());
        out
    }
}

impl Human for AgentList {
    fn human(&self) -> String {
        let mut out = String::new();
        for agent in &self.agents {
            let installed = match (&agent.installed, &agent.version) {
                (true, Some(version)) => version.clone(),
                (true, None) => "installed".into(),
                (false, _) => "not installed".into(),
            };
            let default = if agent.name == self.default_agent {
                "  (default)"
            } else {
                ""
            };
            let _ = writeln!(out, "{:<12} {}{default}", agent.name, installed);
            for model in &agent.models {
                let efforts = if model.efforts.is_empty() {
                    String::new()
                } else {
                    format!("  effort {}", model.efforts.join("|"))
                };
                let _ = writeln!(out, "  {:<28} {}{efforts}", model.id, model.label);
            }
        }
        out
    }
}

impl Human for McpStatus {
    fn human(&self) -> String {
        let mut out = format!("{} MCP servers\n", self.agent);
        if let Some(error) = self.error.as_deref().or(self.message.as_deref()) {
            line(&mut out, "note", error);
        }
        if self.servers.is_empty() {
            out.push_str("  none\n");
        }
        for server in &self.servers {
            let state = if server.connected {
                "connected"
            } else {
                "not connected"
            };
            let _ = writeln!(
                out,
                "  {:<24} {:<14} {}",
                server.name,
                state,
                clip(&server.command, 60)
            );
        }
        out
    }
}

fn setting_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "(unset)".into(),
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl Human for SettingView {
    fn human(&self) -> String {
        let mut out = format!("{} = {}\n", self.key, setting_value(&self.value));
        line(&mut out, "default", setting_value(&self.default));
        let takes = match &self.kind {
            SettingKind::Bool => "true or false".to_string(),
            SettingKind::Integer { min, max } => format!("a whole number from {min} to {max}"),
            SettingKind::Number { min, max } => format!("a number from {min} to {max}"),
            SettingKind::Choice { choices } => choices.join(", "),
            SettingKind::Text { .. } => "text".to_string(),
        };
        line(&mut out, "takes", takes);
        line(&mut out, "about", &self.help);
        out
    }
}

impl Human for SettingList {
    fn human(&self) -> String {
        let mut out = String::new();
        for setting in &self.settings {
            let changed = if setting.value != setting.default {
                "*"
            } else {
                " "
            };
            let _ = writeln!(
                out,
                "{changed} {:<32} {}",
                setting.key,
                clip(&setting_value(&setting.value), 40)
            );
        }
        out.push_str("(* differs from the default)\n");
        out
    }
}

impl Human for WorktreeList {
    fn human(&self) -> String {
        if self.worktrees.is_empty() {
            return format!("no worktrees under {}", self.base_dir);
        }
        let mut out = String::new();
        for worktree in &self.worktrees {
            let usage = match worktree.usage {
                WorktreeUse::Active => "active",
                WorktreeUse::Finished => "finished",
                WorktreeUse::Unowned => "unowned",
            };
            let bytes = worktree.size_bytes.map(size).unwrap_or_default();
            let _ = writeln!(
                out,
                "{:<9} {:>9}  {}  {}",
                usage,
                bytes,
                worktree.name,
                worktree.project.as_deref().unwrap_or("")
            );
        }
        if let Some(total) = self.total_size_bytes {
            let _ = writeln!(out, "total {}", size(total));
        }
        out
    }
}

impl Human for WorktreesCleaned {
    fn human(&self) -> String {
        let verb = if self.dry_run {
            "would remove"
        } else {
            "removed"
        };
        let mut out = format!(
            "{verb} {} worktrees, {}\n",
            self.removed.len(),
            size(self.freed_bytes)
        );
        for path in &self.removed {
            let _ = writeln!(out, "  {path}");
        }
        for skipped in &self.skipped {
            let _ = writeln!(out, "  kept {}: {}", skipped.path, skipped.reason);
        }
        out
    }
}

impl Human for HostView {
    fn human(&self) -> String {
        let enabled = if self.enabled { "" } else { "  (off)" };
        format!(
            "{:<16} {:<13} {}{enabled}",
            self.name, self.status, self.url
        )
    }
}

impl Human for HostList {
    fn human(&self) -> String {
        if self.hosts.is_empty() {
            return "no remote hosts".into();
        }
        self.hosts
            .iter()
            .map(Human::human)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Human for HostRemoved {
    fn human(&self) -> String {
        format!("removed remote host {}", short_id(&self.id))
    }
}

impl Human for DeviceList {
    fn human(&self) -> String {
        if self.devices.is_empty() {
            return "no paired phones".into();
        }
        let mut out = String::new();
        for device in &self.devices {
            let seen = device
                .last_seen_at
                .map(|at| format!("seen {}", at.format("%Y-%m-%d %H:%M")))
                .unwrap_or_else(|| "never connected".into());
            let _ = writeln!(
                out,
                "{}  {:<24} paired {}  {seen}",
                short_id(&device.id),
                device.name,
                device.paired_at.format("%Y-%m-%d")
            );
        }
        out
    }
}

impl Human for DeviceRevoked {
    fn human(&self) -> String {
        format!("unpaired phone {}", short_id(&self.id))
    }
}

impl Human for BackendStatusView {
    fn human(&self) -> String {
        let mut out = format!("chro {} {} at {}\n", self.version, self.status, self.url);
        line(&mut out, "contract", &self.contract_rev);
        line(
            &mut out,
            "runtime",
            format!("{} (pid {})", self.runtime_id, self.pid),
        );
        line(&mut out, "started", self.started_at);
        line(&mut out, "uptime", format!("{}s", self.uptime_seconds));
        line(&mut out, "turns", self.running_turns);
        line(&mut out, "clients", self.connected_clients);
        line(&mut out, "database", &self.db_path);
        line(&mut out, "log", &self.log_path);
        out
    }
}

impl Human for BackendDrainView {
    fn human(&self) -> String {
        format!(
            "Backend {}. Running turns: {}",
            self.status, self.running_turns
        )
    }
}

impl Human for BackendStopView {
    fn human(&self) -> String {
        format!(
            "Backend {}. Interrupted turns: {}",
            self.status, self.interrupted_turns
        )
    }
}

impl Human for BackendLogsView {
    fn human(&self) -> String {
        self.lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_one_line_and_marks_the_cut() {
        assert_eq!(clip("a\nb  c", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn show_lists_each_queued_message_with_the_id_unqueue_takes() {
        let id = uuid::Uuid::new_v4();
        let view = SessionView {
            id: uuid::Uuid::nil(),
            slug: Some("ab12cd34".into()),
            title: "Fix login".into(),
            project: ProjectView {
                id: uuid::Uuid::nil(),
                slug: None,
                name: "repo".into(),
                path: "/tmp/repo".into(),
            },
            state: SessionState::Running,
            status: "in_progress".into(),
            agent: None,
            branch: None,
            worktree: None,
            delegated_workspace: None,
            note: None,
            summary: None,
            turn: None,
            queue: vec![QueuedMessage {
                id,
                prompt: "Also cover\nlogout".into(),
                created_at: chrono::Utc::now(),
            }],
            parent: None,
            children: Vec::new(),
            icon: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        assert!(view
            .human()
            .contains(&format!("queued   {id}  Also cover logout")));
    }
}
