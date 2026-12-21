//! The relay transport as a synchronous XHR: the one blocking request a browser has, allowed in a
//! Web Worker and, with a console warning, on the page.

use crate::http::Transport;
use web_sys::XmlHttpRequest;

pub struct Xhr;

impl Transport for Xhr {
    fn post(&self, endpoint: &str, envelope: &str) -> (u16, String) {
        let cross_origin = !endpoint.starts_with('/');
        let run = || -> Result<(u16, String), wasm_bindgen::JsValue> {
            let xhr = XmlHttpRequest::new()?;
            xhr.open_with_async("POST", endpoint, false)?;
            // A simple request: no preflight, whatever the venue's URL.
            xhr.set_request_header("Content-Type", "text/plain;charset=UTF-8")?;
            if cross_origin && super::config().token.is_none() {
                // Behind Cloudflare Access on another origin: its cookie must go along.
                xhr.set_with_credentials(true);
            }
            xhr.send_with_opt_str(Some(envelope))?;
            let status = xhr.status()?;
            let text = xhr.response_text()?.unwrap_or_default();
            Ok((status, text))
        };
        run().unwrap_or((0, String::new()))
    }
}
