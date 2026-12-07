-- IM conversation-to-session bindings, event deduplication, and cursors.

CREATE TABLE im_bindings (
    platform   TEXT NOT NULL,
    account_id TEXT NOT NULL,
    chat_id    TEXT NOT NULL,
    thread_id  TEXT NOT NULL DEFAULT '',
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (platform, account_id, chat_id, thread_id)
);

CREATE INDEX im_bindings_by_session ON im_bindings(session_id);

CREATE TABLE im_seen_events (
    platform   TEXT NOT NULL,
    event_id   TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    PRIMARY KEY (platform, event_id)
);

CREATE INDEX im_seen_events_expiry ON im_seen_events(expires_at);

CREATE TABLE im_cursors (
    platform   TEXT NOT NULL,
    account_id TEXT NOT NULL,
    cursor     TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (platform, account_id)
);
