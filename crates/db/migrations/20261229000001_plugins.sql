ALTER TABLE approvals ADD COLUMN rule_matches TEXT NOT NULL DEFAULT '[]';

CREATE TABLE plugins (
    project_id BLOB NOT NULL REFERENCES project_records(id) ON DELETE CASCADE,
    plugin TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    settings TEXT NOT NULL DEFAULT '{}',
    secret_masks TEXT NOT NULL DEFAULT '{}',
    last_error TEXT,
    PRIMARY KEY (project_id, plugin)
);

CREATE TABLE trust_grants (
    id INTEGER PRIMARY KEY,
    project_id BLOB NOT NULL,
    plugin TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    approved_by TEXT NOT NULL,
    approved_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    revoked_at TEXT,
    last_error TEXT,
    FOREIGN KEY(project_id, plugin) REFERENCES plugins(project_id, plugin) ON DELETE CASCADE
);
CREATE INDEX plugin_history ON trust_grants(project_id, plugin, id);
CREATE UNIQUE INDEX current_grant ON trust_grants(project_id, plugin) WHERE revoked_at IS NULL;
