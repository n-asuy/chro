-- Every archived session records why it was archived: 'manual' for an
-- archive a person made, which used to leave archive_reason NULL. Clients
-- tell an archive from a deletion by the reason the archived row carries.
UPDATE task_records
SET archive_reason = 'manual'
WHERE status = 'cancelled' AND archive_reason IS NULL;
