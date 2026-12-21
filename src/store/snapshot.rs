//! The whole database as bytes, for a build with no file system to keep it in: the browser
//! build holds it in memory and saves it to IndexedDB (`store::web`). The same bytes also move
//! a desktop database into the browser, and back.

// Only the browser build opens a store this way; the desktop has its file.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use super::Store;
use rusqlite::{Connection, MAIN_DB};
use std::time::Duration;

/// Bytes 18 and 19 of a database file: the format versions a reader and a writer need. 2 means
/// WAL, which a database in memory cannot use; 1 is the rollback journal.
const FORMAT_VERSIONS: std::ops::Range<usize> = 18..20;

impl Store {
    /// A store held in memory, starting from `snapshot` (as [`Self::snapshot`] gave it, or a
    /// desktop `degenview.sqlite` closed cleanly), or empty. Tables this version adds are created.
    pub fn open_snapshot(snapshot: Option<&[u8]>) -> rusqlite::Result<Self> {
        let mut connection = Connection::open_in_memory()?;
        connection.busy_timeout(Duration::from_secs(5))?;
        if let Some(bytes) = snapshot.filter(|bytes| !bytes.is_empty()) {
            let mut image = bytes.to_vec();
            if image.len() >= FORMAT_VERSIONS.end {
                // A desktop database is in WAL mode; in memory it is read as a plain one.
                image[FORMAT_VERSIONS].fill(1);
            }
            let size = image.len();
            connection.deserialize_read_exact(MAIN_DB, image.as_slice(), size, false)?;
            // Fails here, and not at the first read, on bytes that are no database.
            connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        }
        let store = Self {
            connection,
            frame_caches: Default::default(),
            deferred: Default::default(),
        };
        store.create_schema()?;
        Ok(store)
    }

    /// The whole database as one image, to keep and to open again with [`Self::open_snapshot`].
    /// Taken between transactions: an open one is left out.
    pub fn snapshot(&mut self) -> rusqlite::Result<Vec<u8>> {
        Ok(self.connection.serialize(MAIN_DB)?.to_vec())
    }

    /// A number that grows with every row this connection writes, so a saver can tell whether
    /// anything changed since its last snapshot without taking one.
    pub fn change_count(&self) -> u64 {
        self.connection.total_changes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Row {
        id: u64,
        name: String,
    }

    impl crate::store::Document for Row {
        fn document_id(&self) -> String {
            self.id.to_string()
        }
    }

    fn rows() -> Vec<Row> {
        vec![
            Row {
                id: 1,
                name: "Tech".into(),
            },
            Row {
                id: 2,
                name: "Crypto".into(),
            },
        ]
    }

    #[test]
    fn a_snapshot_opens_again_with_everything_in_it() {
        let mut store = Store::open_snapshot(None).unwrap();
        store.replace_documents("watchlist", &rows()).unwrap();
        store.set_setting("appTheme", &"dark").unwrap();
        let bytes = store.snapshot().unwrap();
        let again = Store::open_snapshot(Some(&bytes)).unwrap();
        assert_eq!(again.documents::<Row>("watchlist"), rows());
        assert_eq!(again.setting::<String>("appTheme").as_deref(), Some("dark"));
    }

    #[test]
    fn the_change_count_moves_with_every_write_and_not_with_reads() {
        let store = Store::open_snapshot(None).unwrap();
        let before = store.change_count();
        let _ = store.documents::<Row>("watchlist");
        assert_eq!(store.change_count(), before);
        store.replace_documents("watchlist", &rows()).unwrap();
        assert!(store.change_count() > before);
    }

    #[test]
    fn a_desktop_database_in_wal_mode_opens_from_its_file() {
        let dir = std::env::temp_dir().join(format!("dv-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("degenview.sqlite");
        {
            let desktop = Store::open(&path).unwrap();
            desktop.replace_documents("watchlist", &rows()).unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes[18], 2, "the desktop file is in WAL mode");
        let web = Store::open_snapshot(Some(&bytes)).unwrap();
        assert_eq!(web.documents::<Row>("watchlist"), rows());
        // And it takes writes: the image was opened resizeable, not read-only.
        web.replace_documents("watchlist", &rows()[..1]).unwrap();
        assert_eq!(web.documents::<Row>("watchlist"), rows()[..1]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bytes_that_are_no_database_are_refused() {
        assert!(
            Store::open_snapshot(Some(b"not a database at all, not even close......")).is_err()
        );
        // Nothing saved yet is an empty store.
        assert!(Store::open_snapshot(Some(b"")).is_ok());
    }
}
