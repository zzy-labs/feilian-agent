-- Pinned sessions sort first in the sidebar.
--
-- A nullable timestamp rather than a boolean: pinned order is newest-first, so the
-- moment of pinning is the sort key, and null keeps "never pinned" distinguishable
-- from "pinned then unpinned" without a second column.
ALTER TABLE sessions ADD COLUMN pinned_at INTEGER;
