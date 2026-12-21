//! Browser WebSockets, opened and read on the host thread (see the module above) and spoken to
//! from any thread through a [`WebLink`].

use crate::feed::{Changes, Dialer, Feed, Link, LinkEvent};
use crate::spin::SpinLock;
use degenview_market::venue::socket::{Frame, Session};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, MessageEvent, WebSocket};

enum Command {
    Send(String),
    Close,
}

struct Shared {
    url: String,
    events: SpinLock<VecDeque<LinkEvent>>,
    commands: SpinLock<VecDeque<Command>>,
    closed: AtomicBool,
}

impl Shared {
    fn hear(&self, event: LinkEvent) {
        if matches!(event, LinkEvent::Closed) && self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.events.lock().push_back(event);
    }
}

/// Dials waiting for the host to open them.
static PENDING: SpinLock<Vec<Arc<Shared>>> = SpinLock::new(Vec::new());

struct HostSocket {
    socket: WebSocket,
    shared: Arc<Shared>,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_close: Closure<dyn FnMut()>,
}

thread_local! {
    static IS_HOST: Cell<bool> = const { Cell::new(false) };
    static SOCKETS: RefCell<Vec<HostSocket>> = const { RefCell::new(Vec::new()) };
    static PUMP: RefCell<Option<Closure<dyn FnMut()>>> = const { RefCell::new(None) };
}

fn is_host() -> bool {
    IS_HOST.with(Cell::get)
}

pub(super) fn become_host() {
    IS_HOST.with(|host| host.set(true));
    let pump = Closure::<dyn FnMut()>::new(pump);
    let global = js_sys::global();
    let set_interval = js_sys::Reflect::get(&global, &"setInterval".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(set_interval) = set_interval {
        let _ = set_interval.call2(&global, pump.as_ref(), &10.into());
    }
    PUMP.with(|slot| *slot.borrow_mut() = Some(pump));
}

/// Opens what was dialled, sends what was queued, and forgets sockets nobody holds.
fn pump() {
    let pending: Vec<Arc<Shared>> = std::mem::take(&mut *PENDING.lock());
    SOCKETS.with(|sockets| {
        let Ok(mut sockets) = sockets.try_borrow_mut() else {
            return; // Called from inside a pump; the timer comes back.
        };
        for shared in pending {
            match open(Arc::clone(&shared)) {
                Ok(socket) => sockets.push(socket),
                Err(_) => shared.hear(LinkEvent::Closed),
            }
        }
        sockets.retain(|host| {
            let open = host.socket.ready_state() == WebSocket::OPEN;
            let connecting = host.socket.ready_state() == WebSocket::CONNECTING;
            let mut commands = host.shared.commands.lock();
            while let Some(command) = commands.front() {
                match command {
                    Command::Send(_) if connecting => break,
                    Command::Send(text) => {
                        if open && host.socket.send_with_str(text).is_err() {
                            host.shared.hear(LinkEvent::Closed);
                        }
                    }
                    Command::Close => {
                        let _ = host.socket.close();
                    }
                }
                commands.pop_front();
            }
            drop(commands);
            let abandoned = Arc::strong_count(&host.shared) == 1;
            if abandoned {
                host.socket.set_onopen(None);
                host.socket.set_onmessage(None);
                host.socket.set_onclose(None);
                let _ = host.socket.close();
            }
            !abandoned
        });
    });
}

fn open(shared: Arc<Shared>) -> Result<HostSocket, JsValue> {
    let socket = WebSocket::new(&shared.url)?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    let on_open = {
        let shared = Arc::clone(&shared);
        Closure::<dyn FnMut()>::new(move || shared.hear(LinkEvent::Open))
    };
    let on_message = {
        let shared = Arc::clone(&shared);
        Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let data = event.data();
            if let Some(text) = data.as_string() {
                shared.hear(LinkEvent::Text(text));
            } else if let Ok(buffer) = data.dyn_into::<js_sys::ArrayBuffer>() {
                shared.hear(LinkEvent::Binary(js_sys::Uint8Array::new(&buffer).to_vec()));
            }
        })
    };
    let on_close = {
        let shared = Arc::clone(&shared);
        Closure::<dyn FnMut()>::new(move || shared.hear(LinkEvent::Closed))
    };
    socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    // An error is always followed by a close, which is what the feed hears.
    socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    Ok(HostSocket {
        socket,
        shared,
        _on_open: on_open,
        _on_message: on_message,
        _on_close: on_close,
    })
}

/// Opens browser WebSockets, through the relay where `RelayConfig::socket_url` says so.
#[derive(Clone, Copy, Debug, Default)]
pub struct WebDialer;

impl Dialer for WebDialer {
    type Link = WebLink;

    fn dial(&self, url: &str, sends: &[String]) -> Result<WebLink, String> {
        let shared = Arc::new(Shared {
            url: super::config().socket_url(url, sends),
            events: SpinLock::new(VecDeque::new()),
            commands: SpinLock::new(VecDeque::new()),
            closed: AtomicBool::new(false),
        });
        PENDING.lock().push(Arc::clone(&shared));
        if is_host() {
            pump();
        }
        Ok(WebLink { shared })
    }
}

/// One browser WebSocket, held from any thread.
pub struct WebLink {
    shared: Arc<Shared>,
}

impl WebLink {
    fn command(&self, command: Command) {
        self.shared.commands.lock().push_back(command);
        if is_host() {
            pump();
        }
    }
}

impl Link for WebLink {
    fn poll(&mut self) -> Option<LinkEvent> {
        self.shared.events.lock().pop_front()
    }

    fn send(&mut self, text: &str) -> bool {
        if self.shared.closed.load(Ordering::Acquire) {
            return false;
        }
        self.command(Command::Send(text.to_owned()));
        true
    }

    fn close(&mut self) {
        self.command(Command::Close);
    }
}

impl Drop for WebLink {
    fn drop(&mut self) {
        self.shared.commands.lock().push_back(Command::Close);
    }
}

type Tick = Closure<dyn FnMut()>;

/// A feed stepped by a timer on this thread, for a host without threads. Stops when dropped.
pub struct FeedHandle {
    stop: Rc<Cell<bool>>,
}

impl FeedHandle {
    pub fn stop(&self) {
        self.stop.set(true);
    }
}

impl Drop for FeedHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs `session` on this thread's event loop, as `feed::run_linked` (or `run_changing` with
/// `changes`) runs it on a thread of its own.
pub fn spawn_feed(
    session: &Session,
    changes: Option<Changes>,
    mut on_link: impl FnMut(bool) + 'static,
    mut on_frame: impl FnMut(Frame<'_>) -> bool + 'static,
) -> FeedHandle {
    let stop = Rc::new(Cell::new(false));
    let mut feed = Feed::new(WebDialer, session, changes, web_time::Instant::now());
    let global = js_sys::global();
    let interval_id: Rc<Cell<Option<JsValue>>> = Rc::new(Cell::new(None));
    let tick: Rc<RefCell<Option<Tick>>> = Rc::new(RefCell::new(None));
    let stopping = Cell::new(false);
    let tick_closure = {
        let stop = Rc::clone(&stop);
        let interval_id = Rc::clone(&interval_id);
        let tick = Rc::clone(&tick);
        let global = global.clone();
        Closure::<dyn FnMut()>::new(move || {
            let now = web_time::Instant::now();
            if stop.get() && !stopping.get() {
                stopping.set(true);
                feed.stop(now, &mut on_link);
            }
            if !feed.is_done() {
                feed.step(now, &mut on_link, &mut on_frame);
            }
            if feed.is_done() {
                if let Some(id) = interval_id.take()
                    && let Ok(clear) = js_sys::Reflect::get(&global, &"clearInterval".into())
                    && let Ok(clear) = clear.dyn_into::<js_sys::Function>()
                {
                    let _ = clear.call1(&global, &id);
                }
                // Dropped on a later turn: a closure must not free itself while it runs.
                let tick = Rc::clone(&tick);
                wasm_bindgen_futures::spawn_local(async move {
                    tick.borrow_mut().take();
                });
            }
        })
    };
    if let Ok(set_interval) = js_sys::Reflect::get(&global, &"setInterval".into())
        && let Ok(set_interval) = set_interval.dyn_into::<js_sys::Function>()
        && let Ok(id) = set_interval.call2(&global, tick_closure.as_ref(), &15.into())
    {
        interval_id.set(Some(id));
    }
    *tick.borrow_mut() = Some(tick_closure);
    FeedHandle { stop }
}
