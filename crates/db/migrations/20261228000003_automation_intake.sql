-- NULL keeps every existing automation on the scheduler. No credentials.
ALTER TABLE automations ADD COLUMN intake TEXT;
ALTER TABLE automation_runs ADD COLUMN external TEXT;
ALTER TABLE automation_runs ADD COLUMN delivery_id TEXT;
ALTER TABLE automation_runs ADD COLUMN thread_key TEXT;
ALTER TABLE automation_runs ADD COLUMN admitted_at INTEGER;
-- Only a request awaiting access needs its expanded, bounded prompt.
ALTER TABLE automation_runs ADD COLUMN pending_prompt TEXT;

CREATE UNIQUE INDEX idx_automation_delivery ON automation_runs(automation_id, delivery_id)
    WHERE delivery_id IS NOT NULL;
CREATE INDEX idx_automation_rate ON automation_runs(automation_id, admitted_at)
    WHERE admitted_at IS NOT NULL;
CREATE INDEX idx_automation_thread ON automation_runs(automation_id, thread_key)
    WHERE thread_key IS NOT NULL;
