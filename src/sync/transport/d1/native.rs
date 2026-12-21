//! The desktop side: commands run in order on a thread of their own, over the app's HTTP agent
//! (which honours the proxy setting).

use super::{D1Config, HttpFuture, HttpReply, Session, SyncHttp};
use crate::sync::transport::{EventSink, SyncTransport, TransportCommand};
use std::sync::mpsc::{self, Sender};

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
    fn post(&self, url: String, body: String) -> HttpFuture {
        let bearer = format!("Bearer {}", self.token);
        let answer = crate::service::net::http::post_json_raw(
            &url,
            &[("Authorization", bearer.as_str())],
            &body,
            MAX_ANSWER_BYTES,
        );
        let result = match answer {
            Ok(raw) => Ok(HttpReply {
                status: raw.status,
                body: raw.body,
            }),
            Err(crate::service::net::http::Error::Status(status)) => Ok(HttpReply {
                status,
                body: String::new(),
            }),
            Err(error) => Err(error.to_string()),
        };
        Box::pin(std::future::ready(result))
    }
}

/// The transport the sync host holds. Sending a command never blocks: it is queued for the
/// thread, which answers through the event sink.
pub struct D1Transport {
    commands: Sender<TransportCommand>,
}

impl D1Transport {
    pub fn new(config: D1Config, events: EventSink) -> Self {
        let (commands, queue) = mpsc::channel::<TransportCommand>();
        let spawned = std::thread::Builder::new()
            .name("degenview-sync-d1".into())
            .spawn(move || {
                let mut session = Session::new(config);
                while let Ok(command) = queue.recv() {
                    pollster::block_on(session.handle(command, &events));
                }
            });
        if let Err(error) = spawned {
            eprintln!("DegenView: could not start D1 sync: {error}");
        }
        Self { commands }
    }
}

impl SyncTransport for D1Transport {
    fn send(&mut self, command: TransportCommand) {
        let _ = self.commands.send(command);
    }
}
