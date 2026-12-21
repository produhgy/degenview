//! A non-blocking request on this thread's event loop, for code that must not block: the D1 sync
//! transport, start-up reads of the relay's settings. Same-origin URLs (`/sync/v1/...`) go
//! straight to the Worker; a venue's URL belongs in `WebHttp` instead, through the relay.

use degenview_market::ports::http::Error;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestInit, Response};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchResponse {
    pub status: u16,
    /// Lower-case names, as the browser shows them (only those CORS exposes, cross-origin).
    pub headers: Vec<(String, String)>,
    pub body: String,
}

fn network(error: JsValue) -> Error {
    Error::Network(
        error
            .as_string()
            .or_else(|| {
                error
                    .dyn_ref::<js_sys::Error>()
                    .map(|error| String::from(error.message()))
            })
            .unwrap_or_else(|| "fetch failed".to_owned()),
    )
}

/// Sends `request` and answers whatever the status; only no answer is an `Err`.
pub async fn request(request: FetchRequest) -> Result<FetchResponse, Error> {
    let init = RequestInit::new();
    init.set_method(&request.method);
    let headers = Headers::new().map_err(network)?;
    for (name, value) in &request.headers {
        headers.append(name, value).map_err(network)?;
    }
    init.set_headers(&headers);
    if let Some(body) = &request.body {
        init.set_body(&JsValue::from_str(body));
    }
    let js_request = Request::new_with_str_and_init(&request.url, &init).map_err(network)?;
    let global = js_sys::global();
    let fetch = js_sys::Reflect::get(&global, &"fetch".into())
        .map_err(network)?
        .dyn_into::<js_sys::Function>()
        .map_err(network)?;
    let promise: js_sys::Promise = fetch
        .call1(&global, &js_request)
        .map_err(network)?
        .dyn_into()
        .map_err(network)?;
    let response: Response = JsFuture::from(promise)
        .await
        .map_err(network)?
        .dyn_into()
        .map_err(network)?;
    let mut headers = Vec::new();
    if let Ok(Some(entries)) = js_sys::try_iter(&response.headers()) {
        for entry in entries.flatten() {
            let pair = js_sys::Array::from(&entry);
            if let (Some(name), Some(value)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
                headers.push((name, value));
            }
        }
    }
    let body = JsFuture::from(response.text().map_err(network)?)
        .await
        .map_err(network)?
        .as_string()
        .unwrap_or_default();
    Ok(FetchResponse {
        status: response.status(),
        headers,
        body,
    })
}

/// [`request`] with its outcome handed to `done` on this thread, for a caller that is not async.
pub fn send(request: FetchRequest, done: impl FnOnce(Result<FetchResponse, Error>) + 'static) {
    wasm_bindgen_futures::spawn_local(async move { done(self::request(request).await) });
}
