-- Flagged items — the human decisions about the Stock worklist.
--
-- Flags themselves are DERIVED, never stored: they are recomputed from receipts,
-- items and sales every time the list is asked for. So an item that gets fixed simply
-- stops being flagged — there is no row to clean up, and no way for the list to go
-- stale or to keep showing a problem that no longer exists.
--
-- What this table remembers is the one thing the data cannot work out for itself:
-- "we looked at this and it is fine". That is deliberately a separate decision from
-- fixing it, because the common case for an odd-looking cost is a unit-of-measure
-- convention (a case price against a unit price) that will never "correct" itself.
--
--   kind          cost | dup | price — which detector the key belongs to
--   key           that detector's stable identity: a UPC, or for a duplicate group the
--                 candidate UPCs joined by '|' in sorted order, so the same group of
--                 UPCs keeps the same key however the query happens to order them.
--   state         dismissed (only terminal state today; 'snoozed' is expressed as
--                 snooze_until, so a snooze that expires needs no writer to wake up)
--   snooze_until  NULL = dismissed until undone; a timestamp = comes back on its own
--   branch_id     NULL = the group install's decision; otherwise scoped to one store
--
-- A dismissed key with an expired snooze is treated as not dismissed (checked in
-- `flags::is_dismissed`, which is unit-tested rather than left to a nightly sweep).

CREATE TABLE item_flags (
  id           INTEGER PRIMARY KEY,
  kind         TEXT NOT NULL,
  key          TEXT NOT NULL,
  state        TEXT NOT NULL DEFAULT 'dismissed',
  note         TEXT,
  branch_id    INTEGER,
  dismissed_by TEXT,
  dismissed_at TEXT,
  snooze_until TEXT,
  UNIQUE (kind, key)
);

CREATE INDEX idx_item_flags_kind_state ON item_flags (kind, state);
