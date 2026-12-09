-- Where a skill came from, and what it needs before it is useful.
--
-- 'bundled' rows are released by the daemon from the binary; 'local' rows come from the
-- user's skills directory. A bundled row whose content_hash no longer matches the file on
-- disk has been edited by the user and must never be overwritten.
ALTER TABLE skills ADD COLUMN source TEXT NOT NULL DEFAULT 'local';
ALTER TABLE skills ADD COLUMN requires_channel TEXT;
ALTER TABLE skills ADD COLUMN requires_bin TEXT;
ALTER TABLE skills ADD COLUMN content_hash TEXT;
