-- Initial schema. Never edit this file once it has shipped; add 002_*.sql.
--
-- Tables that M2+ needs (skills, memories, cron_jobs, compactions) are created
-- now on purpose: retrofitting session lineage or the skill index later means a
-- migration over live user data.

CREATE TABLE sessions (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    cwd        TEXT NOT NULL,
    provider   TEXT,
    model      TEXT,
    -- Compaction creates a child session; subagents hang off their parent.
    parent_id  TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    archived   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX sessions_by_updated ON sessions(updated_at DESC);

CREATE TABLE messages (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    role       TEXT NOT NULL,
    content    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, seq)
);

CREATE INDEX messages_by_session ON messages(session_id, seq);

CREATE TABLE tool_calls (
    id          TEXT PRIMARY KEY,
    message_id  TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    arguments   TEXT NOT NULL,
    result      TEXT,
    status      TEXT NOT NULL,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER
);

CREATE INDEX tool_calls_by_message ON tool_calls(message_id);

-- Replay buffer: clients reconnect with `from_seq` and get the gap.
CREATE TABLE events (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    payload    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);

-- Search is over message bodies. Kept as a plain FTS5 table (not external
-- content) so a message write and its index row are visibly one operation.
CREATE VIRTUAL TABLE messages_fts USING fts5(
    content,
    session_id UNINDEXED,
    message_id UNINDEXED,
    tokenize = 'unicode61'
);

CREATE TABLE skills (
    name       TEXT PRIMARY KEY,
    path       TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    frontmatter TEXT NOT NULL DEFAULT '{}',
    enabled    INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL
);

CREATE TABLE memories (
    scope      TEXT NOT NULL,
    key        TEXT NOT NULL,
    content    TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope, key)
);

CREATE TABLE cron_jobs (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    rrule       TEXT NOT NULL,
    prompt      TEXT NOT NULL,
    target      TEXT NOT NULL DEFAULT '{}',
    next_run_at INTEGER,
    enabled     INTEGER NOT NULL DEFAULT 1,
    created_at  INTEGER NOT NULL
);

CREATE TABLE compactions (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    from_seq   INTEGER NOT NULL,
    to_seq     INTEGER NOT NULL,
    summary    TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
