//! The browser build's entry point: the page calls [`start`] once with its canvas.
//!
//! Order matters (docs: /mnt/project-files/degenview-web/CONTRACT.md): the thread pool, then the
//! network (so every venue built after this goes through the relay), the relay's keys, the store
//! from IndexedDB, the setup every target shares (`prepare`), and last the app on the canvas.

use crate::app::DegenViewApp;
use crate::sync::transport::TransportFactory;
use crate::sync::transport::d1::{BrowserHttp, D1Config, D1Factory};
use crate::sync::transport::service::ServiceSwitch;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// Workers started before the app, so its first jobs do not wait for a worker to boot.
const PREWARMED_WORKERS: usize = 4;

/// Starts DegenView on `canvas`. `token` is the relay's token when the site is not behind
/// Cloudflare Access (the page asks for it once and keeps it); `None` behind Access.
#[wasm_bindgen]
pub async fn start(
    canvas: web_sys::HtmlCanvasElement,
    token: Option<String>,
) -> Result<(), JsValue> {
    let _ = eframe::WebLogger::init(log::LevelFilter::Info);
    if !std::web::cross_origin_isolated() {
        return Err(JsValue::from_str(
            "DegenView needs a cross-origin isolated page (COOP same-origin, COEP require-corp)",
        ));
    }
    std::web::init(PREWARMED_WORKERS).await;

    degenview_net_web::init(degenview_net_web::RelayConfig {
        base_url: String::new(),
        token: token.clone(),
        relayed_socket_hosts: Vec::new(),
    });
    degenview_net_web::web::load_relay_keys().await;

    let store = crate::store::web::open()
        .await
        .map_err(|error| JsValue::from_str(&format!("could not open the database: {error}")))?;
    let _open = crate::prepare(&store);

    // Sync goes through the site's own Worker; there is no iCloud in a browser.
    let sync: Option<Arc<dyn TransportFactory>> = Some(Arc::new(ServiceSwitch::fixed_cloudflare(
        Arc::new(D1Factory::new(D1Config {
            base_url: String::new(),
            http: Arc::new(BrowserHttp { token }),
        })),
    )));

    let options = eframe::WebOptions::default();
    eframe::WebRunner::new()
        .start(
            canvas,
            options,
            Box::new(move |creation| {
                let arrived = crate::service::notify::Notify::from(&creation.egui_ctx);
                crate::service::custom::changes::set_waker(move || arrived.notify());
                Ok(Box::new(DegenViewApp::new(creation, store, sync)))
            }),
        )
        .await
}
