//! Runs in a real browser: `cargo test -p degenview-store-web --target wasm32-unknown-unknown`
//! with `wasm-bindgen-test-runner` as the runner and CHROMEDRIVER set.

#![cfg(target_arch = "wasm32")]

use degenview_store_web::{Shelf, sleep};
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
async fn an_image_put_on_the_shelf_comes_back_byte_for_byte() {
    let shelf = Shelf::open("dv-test-roundtrip").await.unwrap();
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    shelf.put("db", &bytes).await.unwrap();
    assert_eq!(shelf.get("db").await.unwrap(), Some(bytes));
}

#[wasm_bindgen_test]
async fn a_missing_key_is_none_and_a_deleted_one_goes() {
    let shelf = Shelf::open("dv-test-missing").await.unwrap();
    assert_eq!(shelf.get("nothing").await.unwrap(), None);
    shelf.put("gone", b"x").await.unwrap();
    shelf.delete("gone").await.unwrap();
    assert_eq!(shelf.get("gone").await.unwrap(), None);
}

#[wasm_bindgen_test]
async fn a_second_open_sees_what_the_first_saved() {
    {
        let first = Shelf::open("dv-test-reopen").await.unwrap();
        first.put("db", b"saved").await.unwrap();
    }
    sleep(10).await;
    let second = Shelf::open("dv-test-reopen").await.unwrap();
    assert_eq!(
        second.get("db").await.unwrap().as_deref(),
        Some(&b"saved"[..])
    );
}

/// The app's database in the browser: rusqlite over sqlite-wasm-rs, held in memory, saved to the
/// shelf as one image and opened again from it, as `degenview::store::web` does.
#[wasm_bindgen_test]
async fn a_sqlite_database_survives_a_trip_through_the_shelf() {
    use rusqlite::{Connection, MAIN_DB};
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO setting VALUES ('appTheme', '\"dark\"');",
    )
    .unwrap();
    let image = db.serialize(MAIN_DB).unwrap().to_vec();
    let shelf = Shelf::open("dv-test-sqlite").await.unwrap();
    shelf.put("degenview.sqlite", &image).await.unwrap();

    let saved = shelf.get("degenview.sqlite").await.unwrap().unwrap();
    let mut again = Connection::open_in_memory().unwrap();
    let size = saved.len();
    again
        .deserialize_read_exact(MAIN_DB, saved.as_slice(), size, false)
        .unwrap();
    let theme: String = again
        .query_row(
            "SELECT value FROM setting WHERE key = 'appTheme'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(theme, "\"dark\"");
    again
        .execute("INSERT INTO setting VALUES ('more', '1')", [])
        .unwrap();
}

/// A database copied from the desktop app (WAL mode) opens in the browser once its header says
/// rollback journal, which is what `Store::open_snapshot` does.
#[wasm_bindgen_test]
fn a_desktop_database_file_opens_in_the_browser() {
    use rusqlite::{Connection, MAIN_DB};
    let mut image = include_bytes!("fixtures/desktop-wal.sqlite").to_vec();
    assert_eq!(image[18], 2);
    image[18..20].fill(1);
    let mut db = Connection::open_in_memory().unwrap();
    let size = image.len();
    db.deserialize_read_exact(MAIN_DB, image.as_slice(), size, false)
        .unwrap();
    let payload: String = db
        .query_row("SELECT payload FROM watchlist WHERE id = '1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(payload.contains("Tech"));
}
