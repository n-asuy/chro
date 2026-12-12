-- Identity is independent of a checkout path: a reclaimed worktree still
-- owns its surviving branch, and can be restored by the same sessions.
CREATE TABLE worktrees (
    id INTEGER PRIMARY KEY NOT NULL,
    path TEXT UNIQUE,
    git_repo_path TEXT NOT NULL,
    branch TEXT,
    creator_task_id BLOB,
    state TEXT NOT NULL DEFAULT 'ready' CHECK(state IN ('ready', 'creating', 'deleting', 'deleted')),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE UNIQUE INDEX worktree_branch_identity ON worktrees(git_repo_path, branch) WHERE branch IS NOT NULL;
CREATE TABLE worktree_sessions (
    worktree_id INTEGER NOT NULL REFERENCES worktrees(id),
    task_id BLOB NOT NULL REFERENCES task_records(id) ON DELETE CASCADE,
    PRIMARY KEY(worktree_id, task_id)
);
CREATE INDEX worktree_sessions_task ON worktree_sessions(task_id);

INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id, state)
SELECT s.worktree_path, p.git_repo_path, s.id, CASE WHEN s.worktree_deleted = 1 THEN 'deleted' ELSE 'ready' END
FROM task_records s JOIN task_records t ON t.id = s.id
JOIN project_records p ON p.id = t.project_id WHERE s.worktree_path IS NOT NULL;
INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
SELECT w.id, s.id FROM task_records s JOIN worktrees w ON w.path = s.worktree_path
WHERE s.worktree_path IS NOT NULL;

INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id, state)
SELECT s.workspace_path, p.git_repo_path, s.task_id, CASE WHEN s.worktree_deleted = 1 THEN 'deleted' ELSE 'ready' END
FROM task_runs s JOIN task_records t ON t.id = s.task_id
JOIN project_records p ON p.id = t.project_id WHERE s.workspace_path IS NOT NULL AND s.execution_mode = 'local';
INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
SELECT w.id, s.task_id FROM task_runs s JOIN worktrees w ON w.path = s.workspace_path
WHERE s.workspace_path IS NOT NULL AND s.execution_mode = 'local';

INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id, state)
SELECT s.container_ref, p.git_repo_path, s.task_id, CASE WHEN s.worktree_deleted = 1 THEN 'deleted' ELSE 'ready' END
FROM task_runs s JOIN task_records t ON t.id = s.task_id
JOIN project_records p ON p.id = t.project_id WHERE s.container_ref IS NOT NULL AND s.execution_mode = 'local';
INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
SELECT w.id, s.task_id FROM task_runs s JOIN worktrees w ON w.path = s.container_ref
WHERE s.container_ref IS NOT NULL AND s.execution_mode = 'local';

-- Give each legacy path its recorded branch before inserting identities for
-- branches whose checkout path was already cleared. A path qualifies only
-- when its records name exactly one branch: a repository checkout that
-- sessions ran in directly records many branches and owns none of them. A
-- branch checked out at several paths over time belongs to the most recently
-- used one, as git checks a branch out in one worktree at a time. Set-based,
-- so the cost is one pass over the records instead of one per path.
WITH recorded(path, git_repo_path, branch, used_at) AS (
    SELECT s.worktree_path, p.git_repo_path, s.branch, s.created_at
    FROM task_records s JOIN project_records p ON p.id = s.project_id
    WHERE s.worktree_path IS NOT NULL AND s.branch IS NOT NULL
    UNION ALL
    SELECT s.workspace_path, p.git_repo_path, s.branch_name, s.created_at
    FROM task_runs s JOIN task_records t ON t.id = s.task_id JOIN project_records p ON p.id = t.project_id
    WHERE s.workspace_path IS NOT NULL AND s.branch_name IS NOT NULL
    UNION ALL
    SELECT s.container_ref, p.git_repo_path, s.branch_name, s.created_at
    FROM task_runs s JOIN task_records t ON t.id = s.task_id JOIN project_records p ON p.id = t.project_id
    WHERE s.container_ref IS NOT NULL AND s.branch_name IS NOT NULL
),
single_branch(path, git_repo_path, branch, used_at) AS (
    SELECT r.path, r.git_repo_path, min(r.branch), max(datetime(r.used_at))
    FROM recorded r JOIN worktrees w ON w.path = r.path AND w.git_repo_path = r.git_repo_path
    WHERE w.branch IS NULL
    GROUP BY r.path, r.git_repo_path HAVING count(DISTINCT r.branch) = 1
),
claimed(path, branch) AS (
    SELECT path, branch FROM (
        SELECT path, branch, row_number() OVER (
            PARTITION BY git_repo_path, branch ORDER BY used_at DESC, path
        ) AS recency
        FROM single_branch
    ) WHERE recency = 1
)
UPDATE worktrees SET branch = claimed.branch FROM claimed
WHERE worktrees.path = claimed.path AND worktrees.branch IS NULL
  AND NOT EXISTS(
    SELECT 1 FROM worktrees other
    WHERE other.git_repo_path = worktrees.git_repo_path AND other.branch = claimed.branch
);
INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
SELECT p.git_repo_path, s.branch, s.id, 'deleted'
FROM task_records s JOIN task_records t ON t.id = s.id JOIN project_records p ON p.id = t.project_id
WHERE s.branch IS NOT NULL;
INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
SELECT w.id, s.id FROM task_records s JOIN task_records t ON t.id = s.id
JOIN project_records p ON p.id = t.project_id JOIN worktrees w ON w.git_repo_path = p.git_repo_path AND w.branch = s.branch
WHERE s.branch IS NOT NULL;

INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
SELECT p.git_repo_path, s.branch_name, s.task_id, 'deleted'
FROM task_runs s JOIN task_records t ON t.id = s.task_id JOIN project_records p ON p.id = t.project_id
WHERE s.branch_name IS NOT NULL AND s.execution_mode = 'local';
INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
SELECT w.id, s.task_id FROM task_runs s JOIN task_records t ON t.id = s.task_id
JOIN project_records p ON p.id = t.project_id JOIN worktrees w ON w.git_repo_path = p.git_repo_path AND w.branch = s.branch_name
WHERE s.branch_name IS NOT NULL AND s.execution_mode = 'local';

CREATE TRIGGER task_records_worktree_path_insert_worktree AFTER INSERT ON task_records
WHEN NEW.worktree_path IS NOT NULL AND NEW.worktree_deleted = 0
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.worktree_path
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.id)));
    UPDATE worktrees SET path = NEW.worktree_path WHERE path IS NULL AND branch = NEW.branch
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.worktree_path);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.worktree_path, p.git_repo_path, NEW.id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.worktree_path AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.id FROM worktrees WHERE path = NEW.worktree_path;
END;

CREATE TRIGGER task_records_worktree_path_update_worktree AFTER UPDATE ON task_records
WHEN NEW.worktree_path IS NOT NULL AND NEW.worktree_deleted = 0
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.worktree_path
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.id)));
    UPDATE worktrees SET path = NEW.worktree_path WHERE path IS NULL AND branch = NEW.branch
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.worktree_path);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.worktree_path, p.git_repo_path, NEW.id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.worktree_path AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.id FROM worktrees WHERE path = NEW.worktree_path;
END;

CREATE TRIGGER task_runs_workspace_path_insert_worktree AFTER INSERT ON task_runs
WHEN NEW.workspace_path IS NOT NULL AND NEW.worktree_deleted = 0 AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.workspace_path
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id)));
    UPDATE worktrees SET path = NEW.workspace_path WHERE path IS NULL AND branch = NEW.branch_name
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.workspace_path);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.workspace_path, p.git_repo_path, NEW.task_id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.workspace_path AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.task_id FROM worktrees WHERE path = NEW.workspace_path;
END;

CREATE TRIGGER task_runs_workspace_path_update_worktree AFTER UPDATE ON task_runs
WHEN NEW.workspace_path IS NOT NULL AND NEW.worktree_deleted = 0 AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.workspace_path
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id)));
    UPDATE worktrees SET path = NEW.workspace_path WHERE path IS NULL AND branch = NEW.branch_name
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.workspace_path);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.workspace_path, p.git_repo_path, NEW.task_id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.workspace_path AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.task_id FROM worktrees WHERE path = NEW.workspace_path;
END;

CREATE TRIGGER task_runs_container_ref_insert_worktree AFTER INSERT ON task_runs
WHEN NEW.container_ref IS NOT NULL AND NEW.worktree_deleted = 0 AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.container_ref
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id)));
    UPDATE worktrees SET path = NEW.container_ref WHERE path IS NULL AND branch = NEW.branch_name
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.container_ref);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.container_ref, p.git_repo_path, NEW.task_id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.container_ref AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.task_id FROM worktrees WHERE path = NEW.container_ref;
END;

CREATE TRIGGER task_runs_container_ref_update_worktree AFTER UPDATE ON task_runs
WHEN NEW.container_ref IS NOT NULL AND NEW.worktree_deleted = 0 AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (w.path = NEW.container_ref
        OR EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id)));
    UPDATE worktrees SET path = NEW.container_ref WHERE path IS NULL AND branch = NEW.branch_name
        AND git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id)
        AND NOT EXISTS(SELECT 1 FROM worktrees taken WHERE taken.path = NEW.container_ref);
    INSERT OR IGNORE INTO worktrees(path, git_repo_path, creator_task_id)
    SELECT NEW.container_ref, p.git_repo_path, NEW.task_id FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    UPDATE worktrees SET state = 'ready' WHERE path = NEW.container_ref AND state = 'deleted';
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT id, NEW.task_id FROM worktrees WHERE path = NEW.container_ref;
END;

CREATE TRIGGER task_records_branch_insert_worktree AFTER INSERT ON task_records
WHEN NEW.branch IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.id) OR (w.branch = NEW.branch AND w.git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id))));
    UPDATE worktrees SET branch = NEW.branch WHERE path = NEW.worktree_path AND branch IS NULL
        AND NOT EXISTS(SELECT 1 FROM worktrees w WHERE w.branch = NEW.branch AND w.git_repo_path = worktrees.git_repo_path);
    INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
    SELECT p.git_repo_path, NEW.branch, NEW.id, 'deleted' FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id;
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT w.id, NEW.id FROM worktrees w JOIN project_records p ON p.git_repo_path = w.git_repo_path
    JOIN task_records t ON t.project_id = p.id WHERE t.id = NEW.id AND w.branch = NEW.branch;
END;

CREATE TRIGGER task_records_branch_update_worktree AFTER UPDATE ON task_records
WHEN NEW.branch IS NOT NULL AND (NEW.worktree_deleted = 0 OR NEW.branch IS NOT OLD.branch)
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.id) OR (w.branch = NEW.branch AND w.git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id))));
    UPDATE worktrees SET branch = NEW.branch WHERE path = NEW.worktree_path AND branch IS NULL
        AND NOT EXISTS(SELECT 1 FROM worktrees w WHERE w.branch = NEW.branch AND w.git_repo_path = worktrees.git_repo_path);
    INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
    SELECT p.git_repo_path, NEW.branch, NEW.id, 'deleted' FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.id;
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT w.id, NEW.id FROM worktrees w JOIN project_records p ON p.git_repo_path = w.git_repo_path
    JOIN task_records t ON t.project_id = p.id WHERE t.id = NEW.id AND w.branch = NEW.branch;
END;

CREATE TRIGGER task_runs_branch_insert_worktree AFTER INSERT ON task_runs
WHEN NEW.branch_name IS NOT NULL AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id) OR (w.branch = NEW.branch_name AND w.git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id))));
    UPDATE worktrees SET branch = NEW.branch_name WHERE path = NEW.workspace_path AND branch IS NULL
        AND NOT EXISTS(SELECT 1 FROM worktrees w WHERE w.branch = NEW.branch_name AND w.git_repo_path = worktrees.git_repo_path);
    INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
    SELECT p.git_repo_path, NEW.branch_name, NEW.task_id, 'deleted' FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT w.id, NEW.task_id FROM worktrees w JOIN project_records p ON p.git_repo_path = w.git_repo_path
    JOIN task_records t ON t.project_id = p.id WHERE t.id = NEW.task_id AND w.branch = NEW.branch_name;
END;

CREATE TRIGGER task_runs_branch_update_worktree AFTER UPDATE ON task_runs
WHEN NEW.branch_name IS NOT NULL AND (NEW.worktree_deleted = 0 OR NEW.branch_name IS NOT OLD.branch_name) AND NEW.execution_mode = 'local'
BEGIN
    SELECT RAISE(ABORT, 'worktree is reserved for deletion') WHERE EXISTS(
        SELECT 1 FROM worktrees w WHERE w.state = 'deleting' AND (EXISTS(SELECT 1 FROM worktree_sessions u WHERE u.worktree_id = w.id AND u.task_id = NEW.task_id) OR (w.branch = NEW.branch_name AND w.git_repo_path = (SELECT p.git_repo_path FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id))));
    UPDATE worktrees SET branch = NEW.branch_name WHERE path = NEW.workspace_path AND branch IS NULL
        AND NOT EXISTS(SELECT 1 FROM worktrees w WHERE w.branch = NEW.branch_name AND w.git_repo_path = worktrees.git_repo_path);
    INSERT OR IGNORE INTO worktrees(git_repo_path, branch, creator_task_id, state)
    SELECT p.git_repo_path, NEW.branch_name, NEW.task_id, 'deleted' FROM task_records t JOIN project_records p ON p.id = t.project_id WHERE t.id = NEW.task_id;
    INSERT OR IGNORE INTO worktree_sessions(worktree_id, task_id)
    SELECT w.id, NEW.task_id FROM worktrees w JOIN project_records p ON p.git_repo_path = w.git_repo_path
    JOIN task_records t ON t.project_id = p.id WHERE t.id = NEW.task_id AND w.branch = NEW.branch_name;
END;

CREATE TRIGGER task_worktree_use_guard BEFORE UPDATE OF status, archived_at ON task_records
WHEN EXISTS(SELECT 1 FROM worktree_sessions u JOIN worktrees w ON w.id = u.worktree_id WHERE u.task_id = NEW.id AND w.state = 'deleting')
BEGIN SELECT RAISE(ABORT, 'worktree is reserved for deletion'); END;
CREATE TRIGGER run_worktree_use_guard BEFORE UPDATE OF status ON task_runs
WHEN NEW.status IN ('pending', 'running') AND EXISTS(
    SELECT 1 FROM worktree_sessions u JOIN worktrees w ON w.id = u.worktree_id WHERE u.task_id = NEW.task_id AND w.state = 'deleting')
BEGIN SELECT RAISE(ABORT, 'worktree is reserved for deletion'); END;
CREATE TRIGGER task_worktree_deleted AFTER UPDATE OF worktree_deleted ON task_records
WHEN NEW.worktree_deleted = 1
BEGIN
    UPDATE worktrees SET state = 'deleted' WHERE path = OLD.worktree_path AND state = 'ready';
END;
