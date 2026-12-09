-- One row per turn run in Cloud: the working states the turn started from and
-- ended in (JSON arrays of {path, commit}, one per repository in the checkout,
-- the commits kept under refs/chro/sessions/), and what became of the result
-- on this computer.
CREATE TABLE cloud_turns (
    task_run_id BLOB PRIMARY KEY REFERENCES task_runs(id) ON DELETE CASCADE,
    task_id BLOB NOT NULL REFERENCES task_records(id) ON DELETE CASCADE,
    snapshot TEXT NOT NULL,
    result TEXT,
    outcome TEXT NOT NULL DEFAULT 'running'
        CHECK (outcome IN ('running', 'applied', 'diverged', 'merged', 'replaced', 'kept', 'failed')),
    conflicts TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now', 'subsec')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now', 'subsec'))
);
CREATE INDEX idx_cloud_turns_task ON cloud_turns(task_id, created_at);
