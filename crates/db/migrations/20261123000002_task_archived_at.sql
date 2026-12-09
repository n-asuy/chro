-- When the session was archived (status 'cancelled'); NULL while it is not.
-- Archived worktrees are reclaimed oldest archive first once their total
-- passes the configured limit, so the order must not move with unrelated
-- edits the way updated_at does.
ALTER TABLE task_records ADD COLUMN archived_at TEXT;

-- Sessions archived before this column existed: their last update is the
-- closest record of the archive (archiving touched updated_at).
UPDATE task_records
SET archived_at = datetime(updated_at)
WHERE status = 'cancelled';
