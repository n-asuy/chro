-- Run lifecycle: a stop request, the agent a run executes with in typed
-- columns, stored approvals, and the upstream remote-execution columns that
-- nothing writes.

-- A run asked to stop stays `running` (and busy) until its process is gone.
ALTER TABLE task_runs ADD COLUMN stop_requested_at TEXT;

-- The agent and its settings, replacing the JSON `executor_label`.
ALTER TABLE task_runs ADD COLUMN executor TEXT;
ALTER TABLE task_runs ADD COLUMN executor_variant TEXT;
ALTER TABLE task_runs ADD COLUMN executor_model TEXT;
ALTER TABLE task_runs ADD COLUMN executor_reasoning_effort TEXT;
ALTER TABLE task_runs ADD COLUMN executor_speed TEXT;

-- A profile label: {"executor": ..., "variant": ..., "model": ...,
-- "reasoning_effort": ..., "speed": ...}. "profile" is an accepted alias of
-- "executor", and agent names may be kebab or lower case. CASE guards keep
-- the JSON functions away from labels that are not JSON.
UPDATE task_runs
SET executor = coalesce(
        json_extract(executor_label, '$.executor'),
        json_extract(executor_label, '$.profile')
    ),
    executor_variant = json_extract(executor_label, '$.variant'),
    executor_model = json_extract(executor_label, '$.model'),
    executor_reasoning_effort = json_extract(executor_label, '$.reasoning_effort'),
    executor_speed = json_extract(executor_label, '$.speed')
WHERE CASE WHEN json_valid(executor_label) THEN json_type(executor_label) END = 'object';

-- A legacy label: the bare agent name, possibly JSON-quoted.
UPDATE task_runs
SET executor = CASE
    WHEN json_valid(trim(executor_label))
        THEN CASE WHEN json_type(trim(executor_label)) = 'text'
                  THEN json_extract(trim(executor_label), '$') END
    ELSE trim(executor_label)
END
WHERE executor IS NULL AND executor_label IS NOT NULL;

-- One spelling: an optional ":variant" suffix dropped, upper snake case.
UPDATE task_runs
SET executor = upper(replace(trim(
    CASE WHEN instr(executor, ':') > 0 THEN substr(executor, 1, instr(executor, ':') - 1)
         ELSE executor END
), '-', '_'))
WHERE executor IS NOT NULL;

UPDATE task_runs SET executor = 'CLAUDE_CODE' WHERE executor = 'CLAUDE';
UPDATE task_runs SET executor = 'ANTIGRAVITY' WHERE executor = 'AGY';

-- Anything else names no agent chro knows: the run records none, and a turn
-- that would continue it fails instead of running another agent.
UPDATE task_runs
SET executor = NULL, executor_variant = NULL, executor_model = NULL,
    executor_reasoning_effort = NULL, executor_speed = NULL
WHERE executor IS NOT NULL
  AND executor NOT IN ('CLAUDE_CODE', 'CODEX', 'PI', 'GEMINI', 'GROK', 'ANTIGRAVITY', 'HERMES');

ALTER TABLE task_runs DROP COLUMN executor_label;

-- Upstream remote-execution and soft-delete columns that nothing writes.
ALTER TABLE task_runs DROP COLUMN dropped;
ALTER TABLE task_runs DROP COLUMN logs_uri;
ALTER TABLE task_runs DROP COLUMN summary_uri;
ALTER TABLE task_runs DROP COLUMN diffs_prefix;
ALTER TABLE task_runs DROP COLUMN logs_retrieval_failed;

-- Approvals an agent asked for, and how they were answered. `responded_by`
-- is the answering actor as JSON (a person, an agent session, or the system
-- for automatic timeouts); `answers` holds question answers as JSON.
CREATE TABLE approvals (
    id              TEXT PRIMARY KEY,
    task_run_id     TEXT NOT NULL REFERENCES task_runs(id) ON DELETE CASCADE,
    tool_name       TEXT NOT NULL,
    tool_input      TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'approved', 'denied', 'timed_out')),
    denial_reason   TEXT,
    answers         TEXT,
    responded_by    TEXT,
    created_at      TEXT NOT NULL,
    timeout_at      TEXT NOT NULL,
    resolved_at     TEXT
);

CREATE INDEX idx_approvals_task_run ON approvals(task_run_id);
CREATE INDEX idx_approvals_pending ON approvals(status) WHERE status = 'pending';
