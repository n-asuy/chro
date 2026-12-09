-- Where the session's latest merge stands, denormalized from task_merges so
-- the session list can show a PR or merged mark without a per-row lookup:
-- 'open' while its pull request is open, 'merged' once that pull request or a
-- local merge landed, NULL otherwise (no merge, a closed pull request, or a
-- reverted local merge). Kept in step by every task_merges write.
ALTER TABLE task_records ADD COLUMN merge_state TEXT;

-- Why the session was archived when the archive was automatic: 'merged' when
-- it was archived because its work merged. NULL for an archive a person made
-- and while the session is not archived.
ALTER TABLE task_records ADD COLUMN archive_reason TEXT;

UPDATE task_records
SET merge_state = (
    SELECT CASE
        WHEN m.merge_type = 'direct' THEN 'merged'
        WHEN m.pr_status IN ('open', 'merged') THEN m.pr_status
    END
    FROM task_merges m
    WHERE m.task_id = task_records.id AND m.reverted_at IS NULL
    ORDER BY m.created_at DESC, m.rowid DESC
    LIMIT 1
);

-- The pull request poller reads open pull requests on every pass.
CREATE INDEX idx_task_merges_open_pr ON task_merges(pr_status) WHERE merge_type = 'pr';
