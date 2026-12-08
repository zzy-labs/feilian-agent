-- Where a session's title came from, so automatic titling knows what it may touch.
--
-- 'default' — the placeholder the client sent when creating the session
-- 'auto'    — generated from the conversation
-- 'user'    — typed by a person; never overwritten automatically
ALTER TABLE sessions ADD COLUMN title_source TEXT NOT NULL DEFAULT 'default';
