//! Sync through a Cloudflare Worker backed by D1, in place of CloudKit. The Worker
//! (`web/worker/src/sync/index.ts`) keeps one zone of records per account with change tags and a
//! change log, behaving as the test cloud (`mock.rs`) does, so the core needs no change: this is
//! another `SyncTransport`. It works wherever HTTP does, so Windows, Linux and the browser build
//! get sync too, against the same data.
//!
//! The session below speaks the Worker's JSON over a blocking [`SyncHttp`]. Commands run one at a
//! time in the order sent, on a thread of their own: over the app's HTTP agent on the desktop, over
//! a synchronous XHR in a Web Worker in a WebAssembly build.

use super::{
    AccountStatus, ErrorKind, EventSink, RawRecord, SendFailure, SentDeleted, SentSaved,
    StagedChange, StagedOp, SyncTransport, TransportCommand, TransportEvent, TransportFactory,
    ZoneEvent,
};
use crate::model::encoding::{base64_decode, base64_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub use native::UreqHttp;
#[cfg(target_arch = "wasm32")]
pub use web::BrowserHttp;

/// What the Worker answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
}

/// POSTs JSON to the Worker. Credentials are the implementation's: a bearer token on the desktop,
/// the Cloudflare Access cookie of the page in a browser.
pub trait SyncHttp: Send + Sync {
    /// Waits for the answer, or says why none came (the network, a proxy). Called on the
    /// transport's own thread only.
    fn post(&self, url: String, body: String) -> Result<HttpReply, String>;
}

/// Where the Worker is and how to reach it.
#[derive(Clone)]
pub struct D1Config {
    /// The Worker's origin, such as `https://charts.example.com`; `/sync/v1/...` is added.
    pub base_url: String,
    pub http: Arc<dyn SyncHttp>,
}

/// What the engine keeps between launches for this transport: who this device is to the Worker
/// (so it is not sent its own saves back) and how far it has fetched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct EngineState {
    device: String,
    token: i64,
}

impl EngineState {
    fn decode(bytes: Option<&[u8]>) -> Self {
        let mut state: Self = bytes
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .unwrap_or_default();
        if state.device.is_empty() {
            state.device = new_device();
            state.token = 0;
        }
        state
    }

    fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

fn new_device() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // No randomness at all is not worth failing sync for: the clock still tells devices apart.
        bytes[..8].copy_from_slice(&crate::clock::now_ms().to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Change tags travel as integers; the engine holds them as bytes, as it does CloudKit's.
fn tag_bytes(tag: i64) -> Vec<u8> {
    tag.to_le_bytes().to_vec()
}

fn tag_of(bytes: &[u8]) -> Option<i64> {
    bytes.try_into().ok().map(i64::from_le_bytes)
}

fn error_kind(kind: &str) -> ErrorKind {
    match kind {
        "server_record_changed" => ErrorKind::ServerRecordChanged,
        "unknown_item" => ErrorKind::UnknownItem,
        "zone_not_found" => ErrorKind::ZoneNotFound,
        "too_large" => ErrorKind::TooLarge,
        _ => ErrorKind::Unknown,
    }
}

/// What a failed request means to the engine.
fn http_failure(result: &Result<HttpReply, String>) -> (ErrorKind, String) {
    match result {
        Err(message) => (ErrorKind::Network, message.clone()),
        Ok(reply) => {
            let kind = match reply.status {
                401 | 403 => ErrorKind::AccountUnavailable,
                413 => ErrorKind::TooLarge,
                429 => ErrorKind::RateLimited,
                500..=599 => ErrorKind::Network,
                _ => ErrorKind::Unknown,
            };
            (
                kind,
                format!("The sync server answered HTTP {}.", reply.status),
            )
        }
    }
}

fn wire_record(value: &Value) -> Option<RawRecord> {
    Some(RawRecord {
        name: value.get("name")?.as_str()?.to_owned(),
        schema_version: u32::try_from(value.get("schema_version")?.as_u64()?).ok()?,
        revision: value.get("revision")?.as_u64()?,
        origin_device: value.get("origin_device")?.as_str()?.to_owned(),
        modified_ms: value.get("modified_ms")?.as_i64()?,
        payload: base64_decode(value.get("payload")?.as_str()?)?,
        system_fields: tag_bytes(value.get("tag")?.as_i64()?),
        server_modified_ms: None,
    })
}

fn change_json(change: &StagedChange) -> Value {
    match &change.op {
        StagedOp::Delete => json!({
            "seq": change.outbox_seq,
            "name": change.name.render(),
            "op": "delete",
        }),
        StagedOp::Save {
            record,
            system_fields,
        } => json!({
            "seq": change.outbox_seq,
            "name": change.name.render(),
            "op": "save",
            "tag": system_fields.as_deref().and_then(tag_of),
            "record": {
                "schema_version": record.schema_version,
                "revision": record.revision,
                "origin_device": record.origin_device,
                "modified_ms": record.modified_ms,
                "payload": base64_encode(&record.payload),
            },
        }),
    }
}

/// Reads the Worker's answer to a send. Every staged change is accounted for: one the answer does
/// not mention failed, so the engine sends it again.
fn sent_event(staged: &[StagedChange], body: &Value) -> TransportEvent {
    let mut saved = Vec::new();
    let mut deleted = Vec::new();
    let mut failed = Vec::new();
    let mut answered = std::collections::HashSet::new();
    let list = |key: &str| {
        body.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for item in list("saved") {
        let (Some(seq), Some(name), Some(tag)) = (
            item.get("seq").and_then(Value::as_i64),
            item.get("name").and_then(Value::as_str),
            item.get("tag").and_then(Value::as_i64),
        ) else {
            continue;
        };
        answered.insert(seq);
        saved.push(SentSaved {
            outbox_seq: seq,
            name: name.to_owned(),
            system_fields: tag_bytes(tag),
            server_modified_ms: None,
        });
    }
    for item in list("deleted") {
        let (Some(seq), Some(name)) = (
            item.get("seq").and_then(Value::as_i64),
            item.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        answered.insert(seq);
        deleted.push(SentDeleted {
            outbox_seq: seq,
            name: name.to_owned(),
        });
    }
    for item in list("failed") {
        let (Some(seq), Some(name)) = (
            item.get("seq").and_then(Value::as_i64),
            item.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        answered.insert(seq);
        failed.push(SendFailure {
            outbox_seq: seq,
            name: name.to_owned(),
            kind: error_kind(item.get("kind").and_then(Value::as_str).unwrap_or("")),
            retry_after_s: None,
            message: item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            server_record: item.get("server_record").and_then(wire_record),
        });
    }
    for change in staged {
        if !answered.contains(&change.outbox_seq) {
            failed.push(SendFailure {
                outbox_seq: change.outbox_seq,
                name: change.name.render(),
                kind: ErrorKind::Unknown,
                retry_after_s: None,
                message: "The sync server did not answer for this change.".into(),
                server_record: None,
            });
        }
    }
    TransportEvent::Sent {
        saved,
        deleted,
        failed,
    }
}

/// One device's conversation with the Worker. Not shared: commands reach it one at a time.
pub(crate) struct Session {
    config: D1Config,
    state: EngineState,
    user_hash: Option<String>,
    staged: Vec<StagedChange>,
}

impl Session {
    pub(crate) fn new(config: D1Config) -> Self {
        Self {
            config,
            state: EngineState::decode(None),
            user_hash: None,
            staged: Vec::new(),
        }
    }

    fn post(&self, route: &str, body: Value) -> Result<HttpReply, String> {
        let url = format!(
            "{}/sync/v1/{route}",
            self.config.base_url.trim_end_matches('/')
        );
        self.config.http.post(url, body.to_string())
    }

    /// Posts and reads a JSON answer, or says what went wrong as the engine sees it.
    fn call(&self, route: &str, body: Value) -> Result<Value, (ErrorKind, String)> {
        let result = self.post(route, body);
        match &result {
            Ok(reply) if (200..300).contains(&reply.status) => serde_json::from_str(&reply.body)
                .map_err(|_| (ErrorKind::Unknown, "The sync server sent no JSON.".into())),
            _ => Err(http_failure(&result)),
        }
    }

    pub(crate) fn handle(&mut self, command: TransportCommand, emit: &EventSink) {
        match command {
            TransportCommand::Start { engine_state, .. } => {
                self.state = EngineState::decode(engine_state.as_deref());
                self.staged.clear();
                emit(TransportEvent::Ready);
            }
            TransportCommand::AccountCheck => {
                let status = match self.call("account", json!({})) {
                    Ok(body) => match body.get("user_hash").and_then(Value::as_str) {
                        Some(hash) => AccountStatus::Available {
                            user_hash: hash.to_owned(),
                        },
                        None => AccountStatus::CouldNotDetermine,
                    },
                    Err((ErrorKind::AccountUnavailable, _)) => AccountStatus::NoAccount,
                    Err((ErrorKind::Network, _)) => AccountStatus::TemporarilyUnavailable,
                    Err(_) => AccountStatus::CouldNotDetermine,
                };
                self.user_hash = match &status {
                    AccountStatus::Available { user_hash } => Some(user_hash.clone()),
                    _ => None,
                };
                emit(TransportEvent::Account(status));
            }
            TransportCommand::EnsureZone => {
                if let Err((kind, message)) = self.call("zone", json!({"op": "ensure"})) {
                    emit(TransportEvent::Error { kind, message });
                }
            }
            TransportCommand::Stage {
                account_hash,
                changes,
            } => {
                // Never stage data bound to one account for another account's database.
                if self.user_hash.as_deref() != Some(account_hash.as_str()) {
                    return;
                }
                for change in changes {
                    self.staged.retain(|existing| existing.name != change.name);
                    self.staged.push(change);
                }
            }
            TransportCommand::Send => self.send_staged(emit),
            TransportCommand::Fetch { id } => self.fetch(id, emit),
            TransportCommand::DeleteZone => match self.call("zone", json!({"op": "delete"})) {
                Ok(_) => emit(TransportEvent::ZoneDeleted),
                Err((kind, message)) => emit(TransportEvent::Error { kind, message }),
            },
            TransportCommand::Stop => self.staged.clear(),
        }
    }

    fn send_staged(&mut self, emit: &EventSink) {
        if self.staged.is_empty() {
            return;
        }
        let staged = std::mem::take(&mut self.staged);
        let body = json!({
            "device": self.state.device,
            "changes": staged.iter().map(change_json).collect::<Vec<_>>(),
        });
        match self.call("send", body) {
            Ok(answer) => emit(sent_event(&staged, &answer)),
            Err((kind, message)) => emit(TransportEvent::Sent {
                saved: Vec::new(),
                deleted: Vec::new(),
                failed: staged
                    .into_iter()
                    .map(|change| SendFailure {
                        outbox_seq: change.outbox_seq,
                        name: change.name.render(),
                        kind,
                        retry_after_s: None,
                        message: message.clone(),
                        server_record: None,
                    })
                    .collect(),
            }),
        }
    }

    /// Fetches page by page. Each page is delivered as it comes; the new position is handed to
    /// the engine (to keep once applied) only when the last page has been delivered.
    fn fetch(&mut self, id: u64, emit: &EventSink) {
        let catch_up = self.state.token == 0;
        let mut token = self.state.token;
        loop {
            let body = json!({
                "device": self.state.device,
                "token": token,
                "catch_up": catch_up,
            });
            let page = match self.call("fetch", body) {
                Ok(page) => page,
                Err((kind, message)) => {
                    emit(TransportEvent::FetchFailed { id, kind, message });
                    return;
                }
            };
            match page.get("zone_event").and_then(Value::as_str) {
                Some("deleted") => emit(TransportEvent::Zone(ZoneEvent::Deleted)),
                Some("encrypted_data_reset") => {
                    emit(TransportEvent::Zone(ZoneEvent::EncryptedDataReset));
                }
                _ => {}
            }
            let records: Vec<RawRecord> = page
                .get("records")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(wire_record).collect())
                .unwrap_or_default();
            let deletions: Vec<String> = page
                .get("deletions")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if !records.is_empty() || !deletions.is_empty() {
                emit(TransportEvent::Fetched { records, deletions });
            }
            let next = page.get("token").and_then(Value::as_i64).unwrap_or(token);
            let more = page.get("more").and_then(Value::as_bool).unwrap_or(false);
            if more && next <= token {
                emit(TransportEvent::FetchFailed {
                    id,
                    kind: ErrorKind::Unknown,
                    message: "The sync server's change list did not move on.".into(),
                });
                return;
            }
            token = next;
            if !more {
                break;
            }
        }
        self.state.token = token;
        emit(TransportEvent::State(self.state.encode()));
        emit(TransportEvent::FetchComplete { id });
    }
}

/// Creates D1 transports for the sync host.
pub struct D1Factory {
    config: D1Config,
}

impl D1Factory {
    pub fn new(config: D1Config) -> Self {
        Self { config }
    }
}

impl TransportFactory for D1Factory {
    fn environment(&self) -> Result<String, String> {
        Ok("D1".into())
    }

    fn create(&self, events: EventSink) -> Box<dyn SyncTransport + Send> {
        Box::new(D1Transport::new(self.config.clone(), events))
    }
}

/// The transport the sync host holds. Sending a command never blocks: it is queued for a thread
/// that carries them out in order and answers through the event sink.
///
/// The thread is this transport's own on every target. The sync host's worker waits on its
/// channel and never returns to an event loop, so in a browser nothing async started there
/// (`spawn_local`, `fetch`) would ever run.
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
                    session.handle(command, &events);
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

    /// The Worker's change tags are random and carry no time: revisions tell versions apart.
    fn server_modified(&self, _system_fields: &[u8]) -> Option<i64> {
        None
    }
}

#[cfg(test)]
mod tests;
