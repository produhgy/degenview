//! The store in the browser build. The database lives in memory and is kept as one image in
//! IndexedDB (`degenview_store_web::Shelf`): [`open`] reads it before the app starts, and a task
//! on the main thread saves it again a moment after anything is written. Nothing waits on
//! IndexedDB but that task, and it never blocks: it only tries the store's lock.
//!
//! Cloud sync is separate and unchanged: the sync engine and its D1 transport
//! (`sync::transport::d1`) work on this store as they do on the desktop's file.

use super::{SharedStore, Store};
use degenview_store_web::{Shelf, sleep};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

/// The IndexedDB database, and the key the image is kept under.
const SHELF: &str = "degenview";
const IMAGE: &str = "degenview.sqlite";
/// How long a change may wait to be saved: what a closed tab can lose at most.
const SAVE_AFTER_MS: u32 = 1_500;

/// Set once an imported image waits to be opened: the store in memory must not be saved over it.
static REPLACED: AtomicBool = AtomicBool::new(false);

/// Opens the saved store, or a new one the first time. Call on the main thread, before the app
/// starts; it then keeps the store saved for as long as the page lives.
pub async fn open() -> Result<SharedStore, Box<dyn std::error::Error>> {
    let shelf = Shelf::open(SHELF).await?;
    let image = shelf.get(IMAGE).await?;
    let store: SharedStore = Arc::new(Mutex::new(Store::open_snapshot(image.as_deref())?));
    wasm_bindgen_futures::spawn_local(keep_saved(shelf, Arc::clone(&store)));
    Ok(store)
}

/// Saves the store whenever its change count moved since the last save. The image is taken under
/// the lock and written after it is released.
async fn keep_saved(shelf: Shelf, store: SharedStore) {
    let mut saved: Option<u64> = None;
    loop {
        sleep(SAVE_AFTER_MS).await;
        if REPLACED.load(Ordering::Acquire) {
            return;
        }
        let image = {
            let mut guard = match store.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                // Busy: try again on the next round.
                Err(TryLockError::WouldBlock) => continue,
            };
            let count = guard.change_count();
            if saved == Some(count) {
                continue;
            }
            match guard.snapshot() {
                Ok(bytes) => (count, bytes),
                Err(error) => {
                    eprintln!("DegenView: could not take an image of the database: {error}");
                    continue;
                }
            }
        };
        match shelf.put(IMAGE, &image.1).await {
            Ok(()) => saved = Some(image.0),
            Err(error) => eprintln!("DegenView: could not save the database: {error}"),
        }
    }
}

/// Puts `image` (a desktop `degenview.sqlite`, closed cleanly, or an exported image) in place of
/// the saved store. The store in memory is no longer saved; reload the page to open the new one.
/// Refused, and nothing changed, when the bytes are no database this version can open.
pub async fn replace_saved(image: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
    Store::open_snapshot(Some(&image))?;
    REPLACED.store(true, Ordering::Release);
    let shelf = Shelf::open(SHELF).await?;
    if let Err(error) = shelf.put(IMAGE, &image).await {
        REPLACED.store(false, Ordering::Release);
        return Err(error.into());
    }
    Ok(())
}

/// The store as one image, for a download that the desktop app can open as its database file.
pub fn export(store: &SharedStore) -> rusqlite::Result<Vec<u8>> {
    let mut guard = store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.snapshot()
}
