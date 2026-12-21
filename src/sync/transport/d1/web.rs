//! The browser side: commands run in order on the page's event loop, over `fetch` to the Worker
//! on the page's own origin (the Cloudflare Access cookie goes along by itself).

use super::{D1Config, HttpFuture, HttpReply, Session, SyncHttp};
use crate::sync::transport::{EventSink, SyncTransport, TransportCommand};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// `fetch` through the networking crate's helper. `token` is the Worker's token, sent as
/// `x-relay-token` like the relay's (`RelayConfig::token`); `None` behind Cloudflare Access,
/// whose cookie goes along by itself.
pub struct BrowserHttp {
    pub token: Option<String>,
}

impl SyncHttp for BrowserHttp {
    fn post(&self, url: String, body: String) -> HttpFuture {
        let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];
        if let Some(token) = &self.token {
            headers.push(("x-relay-token".to_owned(), token.clone()));
        }
        Box::pin(async move {
            let request = degenview_net_web::web::fetch::FetchRequest {
                method: "POST".into(),
                url,
                headers,
                body: Some(body),
            };
            match degenview_net_web::web::fetch::request(request).await {
                Ok(response) => Ok(HttpReply {
                    status: response.status,
                    body: response.body,
                }),
                Err(error) => Err(error.to_string()),
            }
        })
    }
}

#[derive(Default)]
struct Queue {
    commands: VecDeque<TransportCommand>,
    session: Option<Session>,
    /// Whether a task is draining the queue now.
    draining: bool,
}

/// The transport the sync host holds. A command is queued, and one task at a time runs the queue.
pub struct D1Transport {
    queue: Arc<Mutex<Queue>>,
    events: EventSink,
}

impl D1Transport {
    pub fn new(config: D1Config, events: EventSink) -> Self {
        let queue = Queue {
            session: Some(Session::new(config)),
            ..Queue::default()
        };
        Self {
            queue: Arc::new(Mutex::new(queue)),
            events,
        }
    }
}

fn locked(queue: &Mutex<Queue>) -> std::sync::MutexGuard<'_, Queue> {
    queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl SyncTransport for D1Transport {
    fn send(&mut self, command: TransportCommand) {
        let mut guard = locked(&self.queue);
        guard.commands.push_back(command);
        if guard.draining {
            return;
        }
        guard.draining = true;
        let Some(mut session) = guard.session.take() else {
            return;
        };
        drop(guard);
        let queue = Arc::clone(&self.queue);
        let events = Arc::clone(&self.events);
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                let next = locked(&queue).commands.pop_front();
                let Some(command) = next else {
                    break;
                };
                session.handle(command, &events).await;
            }
            let mut guard = locked(&queue);
            guard.session = Some(session);
            guard.draining = false;
            // Nothing can be queued between the last pop and here: no await lies between them.
        });
    }
}
