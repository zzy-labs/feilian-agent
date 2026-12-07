-- Persist per-session task plans so they survive compaction and reconnects.

CREATE TABLE session_plans (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    plan_json  TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
