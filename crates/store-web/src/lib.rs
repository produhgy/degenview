//! A shelf of byte images in IndexedDB: the browser build keeps its whole database here (one
//! SQLite image, see `degenview::store::web`) and anything else it would have kept as files.
//!
//! IndexedDB is async and its handles belong to the JS event loop of the thread that opened
//! them, so a [`Shelf`] is neither `Send` nor `Sync`: open it, and use it, on one thread (the
//! page's main thread). Nothing here blocks.

#![cfg(target_arch = "wasm32")]

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

// See Cargo.toml: linked for SQLite's host functions.
use sqlite_wasm_rs as _;

use js_sys::{Promise, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbFactory, IdbOpenDbRequest, IdbRequest, IdbTransactionMode};

/// The one object store of a shelf's database.
const STORE: &str = "images";
const VERSION: u32 = 1;

/// Why IndexedDB failed: none in this context (a private window of some browsers), a full quota,
/// a blocked upgrade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn error(value: JsValue) -> Error {
    if let Some(exception) = value.dyn_ref::<web_sys::DomException>() {
        return Error(format!("{}: {}", exception.name(), exception.message()));
    }
    Error(
        value
            .as_string()
            .or_else(|| {
                js_sys::JSON::stringify(&value)
                    .ok()
                    .and_then(|s| s.as_string())
            })
            .unwrap_or_else(|| "IndexedDB failed".into()),
    )
}

/// Resolves when `request` succeeds, with its result; fails with its error.
async fn finished(request: &IdbRequest) -> Result<JsValue, Error> {
    let promise = Promise::new(&mut |resolve, reject| {
        let target = request.clone();
        let on_success = Closure::once_into_js(move |_: web_sys::Event| {
            let _ = resolve.call1(
                &JsValue::NULL,
                &target.result().unwrap_or(JsValue::UNDEFINED),
            );
        });
        let target = request.clone();
        let on_error = Closure::once_into_js(move |_: web_sys::Event| {
            let reason = target
                .error()
                .ok()
                .flatten()
                .map_or(JsValue::from_str("IndexedDB request failed"), JsValue::from);
            let _ = reject.call1(&JsValue::NULL, &reason);
        });
        request.set_onsuccess(Some(on_success.unchecked_ref()));
        request.set_onerror(Some(on_error.unchecked_ref()));
    });
    JsFuture::from(promise).await.map_err(error)
}

/// The `indexedDB` of this context: a window's or a worker's.
fn factory() -> Result<IdbFactory, Error> {
    Reflect::get(&js_sys::global(), &JsValue::from_str("indexedDB"))
        .ok()
        .filter(|value| !value.is_undefined() && !value.is_null())
        .map(JsCast::unchecked_into)
        .ok_or_else(|| Error("IndexedDB is not available here".into()))
}

/// One IndexedDB database holding images by key.
pub struct Shelf {
    db: IdbDatabase,
}

impl Shelf {
    /// Opens the shelf named `name`, making it the first time.
    pub async fn open(name: &str) -> Result<Self, Error> {
        let request: IdbOpenDbRequest = factory()?.open_with_u32(name, VERSION).map_err(error)?;
        let on_upgrade = Closure::once_into_js({
            let request = request.clone();
            move |_: web_sys::Event| {
                if let Ok(result) = request.result() {
                    let db: IdbDatabase = result.unchecked_into();
                    if !db.object_store_names().contains(STORE) {
                        let _ = db.create_object_store(STORE);
                    }
                }
            }
        });
        request.set_onupgradeneeded(Some(on_upgrade.unchecked_ref()));
        let db = finished(&request).await?.unchecked_into();
        Ok(Self { db })
    }

    fn store(&self, mode: IdbTransactionMode) -> Result<web_sys::IdbObjectStore, Error> {
        self.db
            .transaction_with_str_and_mode(STORE, mode)
            .and_then(|transaction| transaction.object_store(STORE))
            .map_err(error)
    }

    /// The image kept under `key`, if any.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        let request = self
            .store(IdbTransactionMode::Readonly)?
            .get(&JsValue::from_str(key))
            .map_err(error)?;
        let value = finished(&request).await?;
        if value.is_undefined() || value.is_null() {
            return Ok(None);
        }
        Ok(Some(Uint8Array::new(&value).to_vec()))
    }

    /// Keeps `bytes` under `key`, replacing what was there. Resolves once IndexedDB has it.
    pub async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), Error> {
        self.put_all(&[(key, bytes)]).await
    }

    /// Keeps every image under its key in one transaction: all of them are kept, or none.
    pub async fn put_all(&self, images: &[(&str, &[u8])]) -> Result<(), Error> {
        let store = self.store(IdbTransactionMode::Readwrite)?;
        let mut requests = Vec::with_capacity(images.len());
        for (key, bytes) in images {
            // A copy the JS side owns: a view into shared wasm memory cannot be stored.
            let copy = Uint8Array::new_with_length(bytes.len() as u32);
            copy.copy_from(bytes);
            requests.push(
                store
                    .put_with_key(&copy.buffer(), &JsValue::from_str(key))
                    .map_err(error)?,
            );
        }
        // Requests of one transaction finish in the order they were made, so the last one's answer
        // is everyone's; an earlier one that fails aborts the rest.
        match requests.last() {
            Some(last) => finished(last).await.map(|_| ()),
            None => Ok(()),
        }
    }

    pub async fn delete(&self, key: &str) -> Result<(), Error> {
        let request = self
            .store(IdbTransactionMode::Readwrite)?
            .delete(&JsValue::from_str(key))
            .map_err(error)?;
        finished(&request).await.map(|_| ())
    }
}

/// Waits `ms` milliseconds on this thread's event loop (a window's or a worker's `setTimeout`).
pub async fn sleep(ms: u32) {
    let promise = Promise::new(&mut |resolve, _| {
        let set_timeout = Reflect::get(&js_sys::global(), &JsValue::from_str("setTimeout"))
            .ok()
            .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
        if let Some(set_timeout) = set_timeout {
            let _ = set_timeout.call2(&JsValue::NULL, &resolve, &JsValue::from(ms));
        } else {
            let _ = resolve.call0(&JsValue::NULL);
        }
    });
    let _ = JsFuture::from(promise).await;
}
