//! The desktop side: the app's HTTP agent, which honours the proxy setting.

use super::{HttpReply, SyncHttp};

/// Answers can carry a page of records, each up to about a megabyte.
const MAX_ANSWER_BYTES: u64 = 256 * 1024 * 1024;

/// POSTs with the app's agent and a bearer token, as the Worker's token sign-in expects.
pub struct UreqHttp {
    token: String,
}

impl UreqHttp {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }
}

impl SyncHttp for UreqHttp {
    fn post(&self, url: String, body: String) -> Result<HttpReply, String> {
        let bearer = format!("Bearer {}", self.token);
        let answer = crate::service::net::http::post_json_raw(
            &url,
            &[("Authorization", bearer.as_str())],
            &body,
            MAX_ANSWER_BYTES,
        );
        match answer {
            Ok(raw) => Ok(HttpReply {
                status: raw.status,
                body: raw.body,
            }),
            Err(crate::service::net::http::Error::Status(status)) => Ok(HttpReply {
                status,
                body: String::new(),
            }),
            Err(error) => Err(error.to_string()),
        }
    }
}
