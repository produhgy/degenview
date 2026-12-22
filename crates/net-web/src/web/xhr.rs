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

    fn get_direct(&self, url: &str) -> Option<(u16, String)> {
        let run = || -> Result<(u16, String), wasm_bindgen::JsValue> {
            let xhr = XmlHttpRequest::new()?;
            xhr.open_with_async("GET", url, false)?;
            xhr.send()?;
            Ok((xhr.status()?, xhr.response_text()?.unwrap_or_default()))
        };
        // A blocked or failed request throws, or ends with status 0.
        run().ok().filter(|&(status, _)| status != 0)
    }
}

/// Posts `body` and waits for the answer, whatever its status; `Err` when none came. On a Web
/// Worker only: a page may not block.
pub fn post_blocking(
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, String), String> {
    let run = || -> Result<(u16, String), wasm_bindgen::JsValue> {
        let xhr = XmlHttpRequest::new()?;
        xhr.open_with_async("POST", url, false)?;
        for (name, value) in headers {
            xhr.set_request_header(name, value)?;
        }
        xhr.send_with_opt_str(Some(body))?;
        Ok((xhr.status()?, xhr.response_text()?.unwrap_or_default()))
    };
    match run() {
        Ok((0, _)) | Err(_) => Err("the sync server could not be reached".to_owned()),
        Ok(answer) => Ok(answer),
    }
}
