-- DegenView sync store: what the desktop app keeps in its iCloud zone, kept in D1 instead.
-- One zone per user. The app's SQLite stays the source of truth; this is only the transport's
-- server side (src/sync/transport/d1 on the Rust side, src/sync/index.ts here).

-- Whether the user's zone exists. Deleting the zone (Settings, "Delete data in the cloud") clears
-- it; the app makes it again before it saves.
CREATE TABLE IF NOT EXISTS sync_zone (
  user TEXT PRIMARY KEY,
  present INTEGER NOT NULL DEFAULT 1
);

-- The latest version of each record. `tag` is the change tag a save must name to replace it
-- (CloudKit's system fields): a random integer, new on every save.
CREATE TABLE IF NOT EXISTS sync_record (
  user TEXT NOT NULL,
  name TEXT NOT NULL,
  schema_version INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  origin_device TEXT NOT NULL,
  modified_ms INTEGER NOT NULL,
  payload BLOB NOT NULL,
  tag INTEGER NOT NULL,
  PRIMARY KEY (user, name)
) WITHOUT ROWID;

-- What changed, in order. A device's fetch position is the highest `seq` it has seen. Kinds:
-- 'saved', 'deleted', 'zone_deleted', 'encrypted_reset'. Deleting a zone removes the user's
-- earlier rows, so a device that fetches afterwards hears only that the zone went.
CREATE TABLE IF NOT EXISTS sync_change (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  user TEXT NOT NULL,
  name TEXT NOT NULL,
  writer TEXT NOT NULL,
  kind TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_change_by_user ON sync_change (user, seq);
