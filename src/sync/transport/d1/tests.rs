//! The D1 transport. The first tests answer from a canned server and need no network. The last
//! ones run the real sync engine on two in-memory devices against a running Worker with a local
//! D1, and are skipped unless `DEGENVIEW_D1_TEST_URL` names one:
//!
//! ```sh
//! cd web/worker && npx wrangler d1 migrations apply degenview-sync --local -c wrangler.sync-dev.toml
//! npx wrangler dev -c wrangler.sync-dev.toml --local --port 8787 &
//! DEGENVIEW_D1_TEST_URL=http://localhost:8787 cargo test d1::tests
//! ```

use super::*;
use crate::store::{SharedStore, Store};
use crate::sync::engine::core::{Effect, Phase, SyncCore};
use crate::sync::record::policy::EntityKind;
use crate::sync::record::{RecordName, SyncRecord};
use crate::sync::tests::core::{Raw, list};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

// MARK: Against a canned server

/// Answers each POST with the next canned reply and remembers what was asked.
#[derive(Default)]
struct Canned {
    replies: Mutex<VecDeque<Result<HttpReply, String>>>,
    asked: Mutex<Vec<(String, Value)>>,
}

impl Canned {
    fn with(replies: Vec<Result<HttpReply, String>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> MutexGuard<'_, Vec<(String, Value)>> {
        self.asked.lock().unwrap()
    }
}

impl SyncHttp for Canned {
    fn post(&self, url: String, body: String) -> Result<HttpReply, String> {
        self.asked
            .lock()
            .unwrap()
            .push((url, serde_json::from_str(&body).unwrap()));
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err("no reply".into()));
        reply
    }
}

fn ok(body: Value) -> Result<HttpReply, String> {
    Ok(HttpReply {
        status: 200,
        body: body.to_string(),
    })
}

/// Runs `commands` through a session and returns what it said.
fn run(http: &Arc<Canned>, commands: Vec<TransportCommand>) -> Vec<TransportEvent> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().unwrap().push(event))
    };
    let mut session = Session::new(D1Config {
        base_url: "https://charts.example/".into(),
        http: Arc::clone(http) as Arc<dyn SyncHttp>,
    });
    for command in commands {
        session.handle(command, &sink);
    }
    std::mem::take(&mut *events.lock().unwrap())
}

fn save(seq: i64, id: &str, tag: Option<i64>) -> StagedChange {
    let name = RecordName::new(EntityKind::Watchlist, id).unwrap();
    StagedChange {
        outbox_seq: seq,
        name: name.clone(),
        op: StagedOp::Save {
            record: SyncRecord {
                name,
                schema_version: 1,
                revision: 3,
                origin_device: "A".into(),
                modified_ms: 9,
                server_modified_ms: None,
                payload: b"{\"x\":1}".to_vec(),
            },
            system_fields: tag.map(tag_bytes),
        },
    }
}

fn account(hash: &str) -> Result<HttpReply, String> {
    ok(json!({"status": "available", "user_hash": hash}))
}

/// The sync host's worker sends a command and then waits on its channel for the rest of its life.
/// In a browser that thread never returns to an event loop, so a transport that ran its requests
/// there would never make one.
#[test]
fn a_command_is_carried_out_while_the_thread_that_sent_it_waits() {
    let http = Canned::with(vec![account("abc")]);
    let (told, heard) = mpsc::channel();
    let sender = std::thread::current().id();
    let sink: EventSink = Arc::new(move |event| {
        let _ = told.send((std::thread::current().id(), event));
    });
    let mut transport = D1Transport::new(
        D1Config {
            base_url: "https://charts.example/".into(),
            http,
        },
        sink,
    );
    transport.send(TransportCommand::AccountCheck);
    let (thread, _) = heard
        .recv_timeout(Duration::from_secs(5))
        .expect("an answer while this thread waits");
    assert_ne!(thread, sender);
}

#[test]
fn the_account_check_binds_the_hash_and_staging_follows_it() {
    let http = Canned::with(vec![
        account("h1"),
        ok(
            json!({"saved": [{"seq": 1, "name": "watchlist.1", "tag": 77}], "deleted": [], "failed": []}),
        ),
    ]);
    let events = run(
        &http,
        vec![
            TransportCommand::AccountCheck,
            // Bound to another account: dropped.
            TransportCommand::Stage {
                account_hash: "other".into(),
                changes: vec![save(9, "9", None)],
            },
            TransportCommand::Stage {
                account_hash: "h1".into(),
                changes: vec![save(1, "1", Some(5))],
            },
            TransportCommand::Send,
        ],
    );
    assert_eq!(
        events[0],
        TransportEvent::Account(AccountStatus::Available {
            user_hash: "h1".into()
        })
    );
    let asked = http.asked();
    assert_eq!(asked[1].0, "https://charts.example/sync/v1/send");
    let changes = asked[1].1["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "only the change for this account is sent");
    assert_eq!(changes[0]["tag"], 5);
    assert_eq!(changes[0]["record"]["payload"], base64_encode(b"{\"x\":1}"));
    assert_eq!(
        events[1],
        TransportEvent::Sent {
            saved: vec![SentSaved {
                outbox_seq: 1,
                name: "watchlist.1".into(),
                system_fields: tag_bytes(77),
                server_modified_ms: None,
            }],
            deleted: vec![],
            failed: vec![],
        }
    );
}

#[test]
fn a_change_the_server_leaves_unanswered_fails_and_a_conflict_carries_the_cloud_copy() {
    let server = json!({"name": "watchlist.2", "schema_version": 1, "revision": 8,
        "origin_device": "B", "modified_ms": 4, "payload": base64_encode(b"{}"), "tag": 12});
    let http = Canned::with(vec![
        account("h"),
        ok(json!({"saved": [], "deleted": [], "failed": [
            {"seq": 2, "name": "watchlist.2", "kind": "server_record_changed", "message": "m", "server_record": server}
        ]})),
    ]);
    let events = run(
        &http,
        vec![
            TransportCommand::AccountCheck,
            TransportCommand::Stage {
                account_hash: "h".into(),
                changes: vec![save(1, "1", None), save(2, "2", Some(3))],
            },
            TransportCommand::Send,
        ],
    );
    let TransportEvent::Sent { failed, .. } = &events[1] else {
        panic!("{events:?}");
    };
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].kind, ErrorKind::ServerRecordChanged);
    let cloud = failed[0].server_record.as_ref().unwrap();
    assert_eq!(
        (cloud.revision, cloud.system_fields.clone()),
        (8, tag_bytes(12))
    );
    assert_eq!(
        (failed[1].outbox_seq, failed[1].kind),
        (1, ErrorKind::Unknown)
    );
}

#[test]
fn a_send_that_never_reaches_the_server_fails_every_change_as_a_network_error() {
    let http = Canned::with(vec![account("h"), Err("connection refused".into())]);
    let events = run(
        &http,
        vec![
            TransportCommand::AccountCheck,
            TransportCommand::Stage {
                account_hash: "h".into(),
                changes: vec![save(1, "1", None)],
            },
            TransportCommand::Send,
        ],
    );
    let TransportEvent::Sent { failed, .. } = &events[1] else {
        panic!("{events:?}");
    };
    assert_eq!(failed[0].kind, ErrorKind::Network);
}

#[test]
fn a_fetch_reads_every_page_and_hands_over_the_position_last() {
    let record = json!({"name": "watchlist.1", "schema_version": 1, "revision": 1,
        "origin_device": "B", "modified_ms": 4, "payload": base64_encode(b"{}"), "tag": 3});
    let http = Canned::with(vec![
        ok(
            json!({"records": [record], "deletions": [], "zone_event": null, "token": 10, "more": true}),
        ),
        ok(
            json!({"records": [], "deletions": ["watchlist.2"], "zone_event": null, "token": 14, "more": false}),
        ),
    ]);
    let events = run(
        &http,
        vec![
            TransportCommand::Start {
                zone: "z".into(),
                engine_state: Some(br#"{"device":"dev1","token":4}"#.to_vec()),
            },
            TransportCommand::Fetch { id: 7 },
        ],
    );
    let asked = http.asked();
    assert_eq!(asked[0].1["token"], 4);
    assert_eq!(asked[0].1["device"], "dev1");
    assert_eq!(asked[0].1["catch_up"], false);
    assert_eq!(asked[1].1["token"], 10);
    assert!(matches!(&events[1], TransportEvent::Fetched { records, .. } if records.len() == 1));
    assert!(
        matches!(&events[2], TransportEvent::Fetched { deletions, .. } if deletions == &["watchlist.2"])
    );
    assert_eq!(
        events[3],
        TransportEvent::State(br#"{"device":"dev1","token":14}"#.to_vec())
    );
    assert_eq!(events[4], TransportEvent::FetchComplete { id: 7 });
}

#[test]
fn a_failed_page_fails_the_fetch_and_keeps_the_old_position() {
    let http = Canned::with(vec![
        ok(
            json!({"records": [], "deletions": ["watchlist.2"], "zone_event": "deleted", "token": 10, "more": true}),
        ),
        Ok(HttpReply {
            status: 503,
            body: String::new(),
        }),
    ]);
    let events = run(&http, vec![TransportCommand::Fetch { id: 1 }]);
    assert_eq!(events[0], TransportEvent::Zone(ZoneEvent::Deleted));
    assert!(matches!(
        events.last(),
        Some(TransportEvent::FetchFailed {
            id: 1,
            kind: ErrorKind::Network,
            ..
        })
    ));
    assert!(!events.iter().any(|e| matches!(e, TransportEvent::State(_))));
}

#[test]
fn a_device_without_state_gets_a_name_and_catches_up_from_the_start() {
    let state = EngineState::decode(None);
    assert_eq!(state.device.len(), 32);
    assert_eq!(state.token, 0);
    let kept = EngineState::decode(Some(&state.encode()));
    assert_eq!(kept, state);
    // CloudKit's state from before a switch to D1 is no state of ours.
    assert_ne!(EngineState::decode(Some(b"\x01\x02")).device, "");
}

#[test]
fn signing_in_fails_as_no_account_and_the_network_as_temporarily_unavailable() {
    let http = Canned::with(vec![
        Ok(HttpReply {
            status: 401,
            body: String::new(),
        }),
        Err("offline".into()),
    ]);
    let events = run(
        &http,
        vec![
            TransportCommand::AccountCheck,
            TransportCommand::AccountCheck,
        ],
    );
    assert_eq!(events[0], TransportEvent::Account(AccountStatus::NoAccount));
    assert_eq!(
        events[1],
        TransportEvent::Account(AccountStatus::TemporarilyUnavailable)
    );
}

// MARK: Against a running Worker

/// The dev Worker (`src/sync/dev.ts`) takes the account from `x-dev-user`, so each test can use
/// an account of its own.
struct DevHttp {
    user: String,
}

impl SyncHttp for DevHttp {
    fn post(&self, url: String, body: String) -> Result<HttpReply, String> {
        let answer = crate::service::net::http::post_json_raw(
            &url,
            &[("x-dev-user", self.user.as_str())],
            &body,
            64 * 1024 * 1024,
        );
        match answer {
            Ok(raw) => Ok(HttpReply {
                status: raw.status,
                body: raw.body,
            }),
            Err(error) => Err(error.to_string()),
        }
    }
}

fn worker_url() -> Option<String> {
    std::env::var("DEGENVIEW_D1_TEST_URL").ok()
}

fn user_hash(user: &str) -> String {
    crate::model::encoding::sha256_hex(format!("degenview-sync:{user}").as_bytes())
}

/// A device: an in-memory database, the real engine and the D1 transport, with fetched changes
/// applied to the database as the app does.
struct Device {
    store: SharedStore,
    core: SyncCore<D1Transport>,
    events: Receiver<TransportEvent>,
}

impl Device {
    fn new(url: &str, user: &str, name: &str) -> Self {
        let store = Store::open_in_memory().unwrap();
        let mut state = store.ensure_sync_state(name, "hw").unwrap();
        state.enabled = true;
        state.account_hash = Some(user_hash(user));
        state.initial_sync_done = true;
        state.dataset_id = Some("test-dataset".into());
        store.save_sync_state(&state).unwrap();
        let store: SharedStore = Arc::new(Mutex::new(store));
        let (tx, events) = mpsc::channel();
        let sink: EventSink = Arc::new(move |event| {
            let _ = tx.send(event);
        });
        let transport = D1Transport::new(
            D1Config {
                base_url: url.into(),
                http: Arc::new(DevHttp { user: user.into() }),
            },
            sink,
        );
        let core = SyncCore::new(store.clone(), transport, Box::new(crate::clock::now_ms));
        Self {
            store,
            core,
            events,
        }
    }

    /// Hands the engine what the Worker says until it has been quiet for a while.
    fn settle(&mut self) {
        self.core.tick();
        while let Ok(event) = self.events.recv_timeout(Duration::from_millis(1500)) {
            let effects = self.core.handle(event);
            self.carry_out(effects);
            self.core.tick();
        }
    }

    fn carry_out(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            if let Effect::RemoteChanges(batch) = &effect {
                let store = self.store.lock().unwrap();
                let state = store.sync_state().unwrap().unwrap();
                let ctx = crate::sync::engine::apply::ApplyCtx {
                    device_id: state.device_id,
                    device_name: state.device_name,
                    now_ms: crate::clock::now_ms(),
                    date: "2026-12-21".into(),
                };
                let mut library = crate::sync::tests::core::FakeLibrary::default();
                crate::sync::engine::apply::apply_batch(&store, &mut library, batch, &ctx).unwrap();
                drop(store);
                self.core.remote_applied(batch.id);
            }
        }
        let more = self.core.take_effects();
        if !more.is_empty() {
            self.carry_out(more);
        }
    }

    fn lists(&self, rows: &[(u64, &str)]) {
        let docs: Vec<Raw> = rows.iter().map(|(id, name)| list(*id, name)).collect();
        self.store
            .lock()
            .unwrap()
            .replace_documents("watchlist", &docs)
            .unwrap();
    }

    fn list_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .store
            .lock()
            .unwrap()
            .documents::<Raw>("watchlist")
            .iter()
            .filter_map(|raw| raw.0["name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }
}

fn fresh_user(test: &str) -> String {
    format!("{test}-{}@test", new_device())
}

#[test]
fn live_a_change_on_one_device_reaches_another() {
    let Some(url) = worker_url() else { return };
    let user = fresh_user("reach");
    let mut a = Device::new(&url, &user, "A");
    a.core.start();
    a.lists(&[(1, "Tech"), (2, "Crypto")]);
    a.settle();
    assert_eq!(
        a.core.status().phase,
        Phase::UpToDate,
        "{:?}",
        a.core.status()
    );
    assert!(a.store.lock().unwrap().outbox().unwrap().is_empty());

    let mut b = Device::new(&url, &user, "B");
    b.core.start();
    b.settle();
    assert_eq!(b.list_names(), ["Crypto", "Tech"]);

    // An edit and a deletion on B come back to A.
    b.lists(&[(1, "Tech stocks")]);
    b.settle();
    a.core.request_sync();
    a.settle();
    assert_eq!(a.list_names(), ["Tech stocks"]);
}

#[test]
fn live_edits_on_both_devices_meet_in_one_state() {
    let Some(url) = worker_url() else { return };
    let user = fresh_user("conflict");
    let mut a = Device::new(&url, &user, "A");
    let mut b = Device::new(&url, &user, "B");
    a.core.start();
    a.lists(&[(1, "Start")]);
    a.settle();
    b.core.start();
    b.settle();
    assert_eq!(b.list_names(), ["Start"]);

    // Both change the same list before either hears of the other.
    a.lists(&[(1, "From A")]);
    b.lists(&[(1, "From B")]);
    a.settle();
    b.settle();
    a.core.request_sync();
    a.settle();
    b.core.request_sync();
    b.settle();
    assert_eq!(a.list_names(), b.list_names(), "the devices disagree");
    assert!(a.store.lock().unwrap().outbox().unwrap().is_empty());
    assert!(b.store.lock().unwrap().outbox().unwrap().is_empty());
}

#[test]
fn live_accounts_do_not_see_each_others_data() {
    let Some(url) = worker_url() else { return };
    let mut a = Device::new(&url, &fresh_user("mine"), "A");
    a.core.start();
    a.lists(&[(1, "Private")]);
    a.settle();
    let mut other = Device::new(&url, &fresh_user("theirs"), "B");
    other.core.start();
    other.settle();
    assert!(other.list_names().is_empty());
}
