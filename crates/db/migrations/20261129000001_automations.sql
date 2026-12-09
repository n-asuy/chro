-- Scheduled automations replace the never-used task_recurrences table.
DROP TABLE IF EXISTS task_recurrences;

-- A prompt that chro sends to an agent on a schedule. Each run is a turn in a
-- session: the automation's own session when reuse_session is set, else a new
-- session per run.
CREATE TABLE automations (
    id                        TEXT PRIMARY KEY,
    project_id                TEXT NOT NULL,
    name                      TEXT NOT NULL,
    prompt                    TEXT NOT NULL,
    -- RFC 5545 recurrence rule without DTSTART; presets are stored expanded.
    rrule                     TEXT NOT NULL,
    dtstart                   TEXT NOT NULL,
    -- IANA time zone the rule's wall-clock times are read in.
    timezone                  TEXT NOT NULL,
    -- ExecutorProfileId as JSON; NULL uses the app's default agent.
    executor_profile          TEXT,
    use_worktree              INTEGER NOT NULL DEFAULT 1,
    reuse_session             INTEGER NOT NULL DEFAULT 1,
    session_id                TEXT,
    precheck_command          TEXT,
    precheck_timeout_secs     INTEGER NOT NULL DEFAULT 60,
    notify                    TEXT NOT NULL DEFAULT 'reported'
                                  CHECK (notify IN ('reported', 'always', 'failed', 'never')),
    missed_run_grace_minutes  INTEGER NOT NULL DEFAULT 720,
    enabled                   INTEGER NOT NULL DEFAULT 1,
    completed                 INTEGER NOT NULL DEFAULT 0,
    next_run_at               TEXT,
    created_at                TEXT NOT NULL DEFAULT (datetime('now', 'subsec')),
    updated_at                TEXT NOT NULL DEFAULT (datetime('now', 'subsec')),
    FOREIGN KEY (project_id) REFERENCES project_records(id) ON DELETE CASCADE,
    FOREIGN KEY (session_id) REFERENCES task_records(id) ON DELETE SET NULL
);

CREATE INDEX idx_automations_due ON automations(enabled, completed, next_run_at);

-- One scheduled occurrence of an automation and what came of it.
CREATE TABLE automation_runs (
    id             TEXT PRIMARY KEY,
    automation_id  TEXT NOT NULL,
    scheduled_for  TEXT NOT NULL,
    started_at     TEXT,
    finished_at    TEXT,
    trigger        TEXT NOT NULL CHECK (trigger IN ('schedule', 'manual')),
    outcome        TEXT NOT NULL CHECK (outcome IN (
                       'running', 'reported', 'no_report', 'failed',
                       'skipped_precheck', 'skipped_missed', 'skipped_overlap')),
    session_id     TEXT,
    task_run_id    TEXT,
    detail         TEXT,
    read_at        TEXT,
    created_at     TEXT NOT NULL DEFAULT (datetime('now', 'subsec')),
    FOREIGN KEY (automation_id) REFERENCES automations(id) ON DELETE CASCADE,
    FOREIGN KEY (session_id) REFERENCES task_records(id) ON DELETE SET NULL,
    FOREIGN KEY (task_run_id) REFERENCES task_runs(id) ON DELETE SET NULL
);

CREATE INDEX idx_automation_runs_automation ON automation_runs(automation_id, created_at);
CREATE INDEX idx_automation_runs_task_run ON automation_runs(task_run_id);
