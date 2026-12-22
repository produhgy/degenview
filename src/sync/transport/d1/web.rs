//! The browser side: a synchronous XHR to the Worker on the page's own origin. It runs on the
//! transport's thread, which is a Web Worker: the one place a browser lets a request block.

use super::{HttpReply, SyncHttp};
use degenview_net_web::web::xhr;

/// POSTs from a Web Worker. `token` is the Worker's token, sent as `x-relay-token` like the
/// relay's (`RelayConfig::token`); `None` behind Cloudflare Access, whose cookie goes along by
/// itself.
pub struct BrowserHttp {
    pub token: Option<String>,
}

impl SyncHttp for BrowserHttp {
    fn post(&self, url: String, body: String) -> Result<HttpReply, String> {
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(token) = &self.token {
            headers.push(("x-relay-token", token.as_str()));
        }
        let (status, body) = xhr::post_blocking(&url, &headers, &body)?;
        Ok(HttpReply { status, body })
    }
}
