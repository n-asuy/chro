-- The checkout belongs to the child independently of the reporting parent.
CREATE TABLE shared_delegations (
    task_id BLOB PRIMARY KEY NOT NULL REFERENCES task_records(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    branch TEXT NOT NULL,
    read_only INTEGER NOT NULL CHECK (read_only IN (0, 1))
);
