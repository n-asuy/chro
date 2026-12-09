-- Why chro itself failed a run: provisioning failed before the agent started,
-- or its execution was lost. The agent's own log cannot say so, and the
-- conversation shows this text as the run's last entry. NULL otherwise.
ALTER TABLE task_runs ADD COLUMN failure TEXT;
