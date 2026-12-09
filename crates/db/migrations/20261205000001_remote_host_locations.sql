-- A session can run on a remote host: `host` names it by `host_id`, the id
-- in the host registry. The registry and the host's key live outside the DB.
CREATE TABLE session_execution_locations_new (
    task_id BLOB PRIMARY KEY REFERENCES task_records(id) ON DELETE CASCADE,
    location TEXT NOT NULL CHECK (location IN ('computer', 'cloud', 'host')),
    host_id TEXT,
    instance_id TEXT,
    endpoint TEXT,
    CHECK ((location = 'host') = (host_id IS NOT NULL))
);
INSERT INTO session_execution_locations_new (task_id, location, instance_id, endpoint)
SELECT task_id, location, instance_id, endpoint FROM session_execution_locations;
DROP TABLE session_execution_locations;
ALTER TABLE session_execution_locations_new RENAME TO session_execution_locations;
