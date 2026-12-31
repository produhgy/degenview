//! The live feeds on browser WebSockets: the same entry points as the app's `service::net::ws`
//! (`run`, `run_frames`, `run_linked`, `run_changing`, `Changes`), so `service::stream`, the quote
//! engine and `live` call them unchanged.
//!
//! Under them is [`Feed`], a state machine that owns no thread and no clock: it is stepped with
//! the time and reads what its [`Link`] heard. The blocking entry points step it in a loop on the
//! feed's own thread (a Web Worker with wasm threads); a host without threads steps it from a
//! timer (`web::spawn_feed`). A browser answers ping frames itself and cannot send one, so
//! [`Keepalive::Frame`] is kept by the data-silence deadline alone.

use crate::sleep::sleep;
use crate::spin::SpinLock;
use degenview_market::venue::socket::{Frame, Gate, Keepalive, Session};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use web_time::Instant;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const PING_AFTER: Duration = Duration::from_secs(15);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a closing socket is given to hear the server's close: a venue that allows one
/// connection refuses the next until then.
const CLOSE_WAIT: Duration = Duration::from_secs(3);
/// How often the blocking loop looks at its link.
const POLL: Duration = Duration::from_millis(15);
/// The most a compressed message may inflate to, as in the app's `service::net::ws`.
const MAX_INFLATED: u64 = 16 * 1024 * 1024;

/// What a connection heard, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    Open,
    Text(String),
    Binary(Vec<u8>),
    /// Closed by either side, or failed. Nothing follows.
    Closed,
}

/// One WebSocket connection, as the feed sees it.
pub trait Link {
    /// The next thing heard, if any; never waits.
    fn poll(&mut self) -> Option<LinkEvent>;
    /// Queues a text message; `false` once the connection is gone.
    fn send(&mut self, text: &str) -> bool;
    /// Starts the closing handshake.
    fn close(&mut self);
}

/// Opens connections.
pub trait Dialer {
    type Link: Link;
    /// `url` is the venue's; `sends` is what will be sent first, which decides whether it goes
    /// through the relay (`RelayConfig::socket_url`).
    fn dial(&self, url: &str, sends: &[String]) -> Result<Self::Link, String>;
}

/// The subscriptions of an open socket, changed by its owner and sent by the feed. Cloned handles
/// share one set.
#[derive(Clone, Default)]
pub struct Changes(Arc<SpinLock<Wanted>>);

#[derive(Default)]
struct Wanted {
    subscribe: Option<Vec<String>>,
    unsent: Vec<String>,
}

impl Changes {
    /// `messages` tell the open connection about the change; `subscribe` asks a new one for
    /// everything wanted now.
    pub fn change(&self, subscribe: Vec<String>, messages: Vec<String>) {
        let mut wanted = self.0.lock();
        wanted.subscribe = Some(subscribe);
        wanted.unsent.extend(messages);
    }

    /// Sends `messages` on the open connection without changing what a new one asks for.
    pub fn send(&self, messages: Vec<String>) {
        self.0.lock().unsent.extend(messages);
    }

    fn on_connect(&self, plan: &Plan) -> Vec<String> {
        let mut wanted = self.0.lock();
        wanted.unsent.clear();
        wanted
            .subscribe
            .clone()
            .unwrap_or_else(|| plan.subscribe.clone())
    }

    fn take_unsent(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unsent)
    }
}

/// What a feed keeps of its `Session`.
#[derive(Clone, Debug)]
struct Plan {
    url: String,
    subscribe: Vec<String>,
    /// Held back until the server has said something, on every connection.
    after: Option<Gate>,
    max_data_silence: Duration,
    keepalive: Keepalive,
}

impl Plan {
    fn of(session: &Session) -> Self {
        Self {
            url: session.url.clone(),
            subscribe: session.subscribe.clone(),
            after: session.after.clone(),
            max_data_silence: session.max_data_silence,
            keepalive: session.keepalive,
        }
    }
}

enum State<L> {
    /// Waiting to dial, until then.
    Waiting(Instant),
    Connecting {
        link: L,
        since: Instant,
    },
    Open {
        link: L,
        health: Health,
    },
    /// Said goodbye; waiting for the server's close until the deadline, then `then`.
    Closing {
        link: L,
        until: Instant,
        then: After,
    },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Reconnect,
    Stop,
}

struct Health {
    last_message: Instant,
    last_data: Instant,
    ping_sent: Option<Instant>,
    beat_sent: Instant,
    /// The session's gate has opened on this connection, or it has none.
    gate_open: bool,
}

/// Exponential reconnect delay, 1 s doubling to 30 s, with up to a quarter of jitter.
struct Backoff {
    next: Duration,
    seed: u32,
}

impl Backoff {
    fn new(seed: u32) -> Self {
        Self {
            next: Duration::from_secs(1),
            seed: seed | 1,
        }
    }

    fn reset(&mut self) {
        self.next = Duration::from_secs(1);
    }

    fn take(&mut self) -> Duration {
        // xorshift: enough to keep many feeds from reconnecting in step.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let jitter = self.next.mul_f64(f64::from(self.seed % 1000) / 4000.0);
        let delay = self.next.saturating_sub(self.next / 8) + jitter;
        self.next = (self.next * 2).min(Duration::from_secs(30));
        delay
    }
}

/// One feed: connects, subscribes, keeps the connection alive and reconnects with a backoff,
/// stepped by its owner.
pub struct Feed<D: Dialer> {
    dialer: D,
    plan: Plan,
    changes: Option<Changes>,
    state: State<D::Link>,
    backoff: Backoff,
    linked: bool,
}

impl<D: Dialer> Feed<D> {
    pub fn new(dialer: D, session: &Session, changes: Option<Changes>, now: Instant) -> Self {
        let seed = session.url.bytes().fold(2_166_136_261u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
        });
        Self {
            dialer,
            plan: Plan::of(session),
            changes,
            state: State::Waiting(now),
            backoff: Backoff::new(seed),
            linked: false,
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Asks the feed to stop: it closes its connection politely and is done once the server
    /// answered or the close wait ran out (keep stepping it until [`Self::is_done`]).
    pub fn stop(&mut self, now: Instant, on_link: &mut dyn FnMut(bool)) {
        self.state = match std::mem::replace(&mut self.state, State::Done) {
            State::Open { mut link, .. } | State::Connecting { mut link, .. } => {
                self.set_linked(false, on_link);
                link.close();
                State::Closing {
                    link,
                    until: now + CLOSE_WAIT,
                    then: After::Stop,
                }
            }
            State::Closing { link, until, .. } => State::Closing {
                link,
                until,
                then: After::Stop,
            },
            State::Waiting(_) | State::Done => State::Done,
        };
    }

    fn set_linked(&mut self, linked: bool, on_link: &mut dyn FnMut(bool)) {
        if self.linked != linked {
            self.linked = linked;
            on_link(linked);
        }
    }

    /// Does what is due at `now`: reads what the link heard, hands each data message to
    /// `on_frame` (which answers whether to keep listening), and sends keepalives and changes.
    /// Answers how long until it next has something to do (a hint; stepping sooner is fine).
    pub fn step(
        &mut self,
        now: Instant,
        on_link: &mut dyn FnMut(bool),
        on_frame: &mut dyn FnMut(Frame<'_>) -> bool,
    ) -> Duration {
        loop {
            let state = std::mem::replace(&mut self.state, State::Done);
            let (next, again) = self.advance(state, now, on_link, on_frame);
            self.state = next;
            if !again {
                break;
            }
        }
        match &self.state {
            State::Waiting(at) => at.saturating_duration_since(now).max(POLL),
            _ => POLL,
        }
    }

    /// One transition; `true` when the new state should be looked at again at once.
    fn advance(
        &mut self,
        state: State<D::Link>,
        now: Instant,
        on_link: &mut dyn FnMut(bool),
        on_frame: &mut dyn FnMut(Frame<'_>) -> bool,
    ) -> (State<D::Link>, bool) {
        match state {
            State::Done => (State::Done, false),
            State::Waiting(at) if now < at => (State::Waiting(at), false),
            State::Waiting(_) => {
                let sends = match &self.changes {
                    Some(changes) => changes
                        .0
                        .lock()
                        .subscribe
                        .clone()
                        .unwrap_or_else(|| self.plan.subscribe.clone()),
                    None => self.plan.subscribe.clone(),
                };
                match self.dialer.dial(&self.plan.url, &sends) {
                    Ok(link) => (State::Connecting { link, since: now }, true),
                    Err(_) => (State::Waiting(now + self.backoff.take()), false),
                }
            }
            State::Connecting { mut link, since } => match link.poll() {
                Some(LinkEvent::Open) => {
                    let messages = match &self.changes {
                        Some(changes) => changes.on_connect(&self.plan),
                        None => self.plan.subscribe.clone(),
                    };
                    if messages.iter().all(|message| link.send(message)) {
                        self.set_linked(true, on_link);
                        let health = Health {
                            last_message: now,
                            last_data: now,
                            ping_sent: None,
                            beat_sent: now,
                            gate_open: self.plan.after.is_none(),
                        };
                        (State::Open { link, health }, true)
                    } else {
                        (self.close(link, now, After::Reconnect, on_link), true)
                    }
                }
                Some(LinkEvent::Closed) => (State::Waiting(now + self.backoff.take()), false),
                Some(_) => (State::Connecting { link, since }, true),
                None if now.duration_since(since) >= CONNECT_TIMEOUT => {
                    link.close();
                    (State::Waiting(now + self.backoff.take()), false)
                }
                None => (State::Connecting { link, since }, false),
            },
            State::Open {
                mut link,
                mut health,
            } => {
                if let Some(changes) = &self.changes
                    && !changes
                        .take_unsent()
                        .iter()
                        .all(|message| link.send(message))
                {
                    return (self.close(link, now, After::Reconnect, on_link), true);
                }
                if let Keepalive::Beat { ping, every, .. } = self.plan.keepalive
                    && now.duration_since(health.beat_sent) >= every
                {
                    link.send(ping);
                    health.beat_sent = now;
                }
                let heard = match (link.poll(), self.plan.keepalive) {
                    (Some(LinkEvent::Binary(bytes)), Keepalive::Gzipped { ping, pong }) => {
                        health.last_message = now;
                        match inflate(&bytes) {
                            Some(text) if text == ping => {
                                link.send(pong);
                                return (State::Open { link, health }, true);
                            }
                            Some(text) => Some(LinkEvent::Text(text)),
                            None => return (State::Open { link, health }, true),
                        }
                    }
                    (heard, _) => heard,
                };
                match heard {
                    Some(LinkEvent::Closed) => {
                        self.set_linked(false, on_link);
                        (State::Waiting(now + self.backoff.take()), false)
                    }
                    Some(LinkEvent::Open) => (State::Open { link, health }, true),
                    Some(LinkEvent::Text(text)) => {
                        health.last_message = now;
                        health.ping_sent = None;
                        if let Keepalive::Text { pong, .. } | Keepalive::Beat { pong, .. } =
                            self.plan.keepalive
                            && text.starts_with(pong)
                        {
                            return (State::Open { link, health }, true);
                        }
                        health.last_data = now;
                        self.backoff.reset();
                        if !health.gate_open
                            && let Some(gate) = &self.plan.after
                            && text.contains(gate.awaits)
                        {
                            if !gate.then.iter().all(|message| link.send(message)) {
                                return (self.close(link, now, After::Reconnect, on_link), true);
                            }
                            health.gate_open = true;
                        }
                        if on_frame(Frame::Text(&text)) {
                            (State::Open { link, health }, true)
                        } else {
                            (self.close(link, now, After::Stop, on_link), true)
                        }
                    }
                    Some(LinkEvent::Binary(bytes)) => {
                        health.last_message = now;
                        health.last_data = now;
                        health.ping_sent = None;
                        self.backoff.reset();
                        if on_frame(Frame::Binary(&bytes)) {
                            (State::Open { link, health }, true)
                        } else {
                            (self.close(link, now, After::Stop, on_link), true)
                        }
                    }
                    None => {
                        let silent = now.duration_since(health.last_data)
                            >= self.plan.max_data_silence
                            || health
                                .ping_sent
                                .is_some_and(|sent| now.duration_since(sent) >= PONG_TIMEOUT);
                        if silent {
                            return (self.close(link, now, After::Reconnect, on_link), true);
                        }
                        if health.ping_sent.is_none()
                            && now.duration_since(health.last_message) >= PING_AFTER
                            && let Keepalive::Text { ping, .. } = self.plan.keepalive
                        {
                            link.send(ping);
                            health.ping_sent = Some(now);
                        }
                        (State::Open { link, health }, false)
                    }
                }
            }
            State::Closing {
                mut link,
                until,
                then,
            } => {
                let closed = loop {
                    match link.poll() {
                        Some(LinkEvent::Closed) => break true,
                        Some(_) => continue,
                        None => break false,
                    }
                };
                if closed || now >= until {
                    match then {
                        After::Stop => (State::Done, false),
                        After::Reconnect => (State::Waiting(now + self.backoff.take()), false),
                    }
                } else {
                    (State::Closing { link, until, then }, false)
                }
            }
        }
    }

    fn close(
        &mut self,
        mut link: D::Link,
        now: Instant,
        then: After,
        on_link: &mut dyn FnMut(bool),
    ) -> State<D::Link> {
        self.set_linked(false, on_link);
        link.close();
        State::Closing {
            link,
            until: now + CLOSE_WAIT,
            then,
        }
    }
}

/// The text a gzip-compressed message holds; `None` for one that is not gzip, is not UTF-8 or
/// inflates past [`MAX_INFLATED`].
fn inflate(bytes: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    let mut decoder = flate2::read::GzDecoder::new(bytes).take(MAX_INFLATED + 1);
    decoder.read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_INFLATED).then_some(text)
}

/// Why a [`converse`] ended without its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unanswered {
    /// The server could not be reached, or closed the connection.
    Unreachable,
    /// The deadline passed.
    Silent,
}

/// One exchange over a connection of its own: subscribes as `session` says and hands every text
/// message to `hear` until it answers `true`. Never reconnects. Blocks its thread, so never the
/// page's.
pub fn converse<D: Dialer>(
    dialer: D,
    session: &Session,
    deadline: Duration,
    hear: &mut dyn FnMut(&str) -> bool,
) -> Result<(), Unanswered> {
    let until = Instant::now() + deadline;
    let mut feed = Feed::new(dialer, session, None, Instant::now());
    let mut answered = false;
    loop {
        let wait = feed.step(Instant::now(), &mut |_| {}, &mut |frame| {
            answered = answered || frame.text().is_some_and(&mut *hear);
            !answered
        });
        if answered {
            // Best effort: the answer is in hand, and the link closes behind it.
            return Ok(());
        }
        if matches!(feed.state, State::Waiting(_) | State::Done) {
            return Err(Unanswered::Unreachable);
        }
        if Instant::now() >= until {
            feed.stop(Instant::now(), &mut |_| {});
            return Err(Unanswered::Silent);
        }
        sleep(wait);
    }
}

/// Steps `feed` on this thread until it is done or `shutdown` is set.
fn drive<D: Dialer>(
    mut feed: Feed<D>,
    shutdown: &AtomicBool,
    mut on_link: impl FnMut(bool),
    mut on_frame: impl FnMut(Frame<'_>) -> bool,
) {
    let mut stopping = false;
    while !feed.is_done() {
        if !stopping && shutdown.load(Ordering::Acquire) {
            stopping = true;
            feed.stop(Instant::now(), &mut on_link);
            continue;
        }
        let wait = feed.step(Instant::now(), &mut on_link, &mut on_frame);
        if !feed.is_done() {
            sleep(wait.min(Duration::from_millis(250)));
        }
    }
}

/// Connects, subscribes and reads until `shutdown`, reconnecting with backoff whenever the socket
/// fails. Every text message goes to `on_text`; it answers whether to keep reading.
pub fn run<D: Dialer>(
    dialer: D,
    session: &Session,
    shutdown: &AtomicBool,
    mut on_text: impl FnMut(&str) -> bool,
) {
    run_frames(dialer, session, shutdown, |frame| {
        frame.text().is_none_or(&mut on_text)
    });
}

/// Like [`run`], for a feed that also sends binary messages.
pub fn run_frames<D: Dialer>(
    dialer: D,
    session: &Session,
    shutdown: &AtomicBool,
    on_frame: impl FnMut(Frame<'_>) -> bool,
) {
    run_linked(dialer, session, shutdown, |_| {}, on_frame);
}

/// Like [`run_frames`], and `on_link` hears the socket come up (`true`, connected and subscribed)
/// and go down (`false`).
pub fn run_linked<D: Dialer>(
    dialer: D,
    session: &Session,
    shutdown: &AtomicBool,
    on_link: impl FnMut(bool),
    on_frame: impl FnMut(Frame<'_>) -> bool,
) {
    drive(
        Feed::new(dialer, session, None, Instant::now()),
        shutdown,
        on_link,
        on_frame,
    );
}

/// Like [`run`], for a socket whose subscriptions change while it is open.
pub fn run_changing<D: Dialer>(
    dialer: D,
    session: &Session,
    changes: &Changes,
    shutdown: &AtomicBool,
    on_link: impl FnMut(bool),
    mut on_text: impl FnMut(&str) -> bool,
) {
    drive(
        Feed::new(dialer, session, Some(changes.clone()), Instant::now()),
        shutdown,
        on_link,
        |frame| frame.text().is_none_or(&mut on_text),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// A socket the test plays the server of.
    #[derive(Default)]
    struct Wire {
        heard: VecDeque<LinkEvent>,
        sent: Vec<String>,
        closed: bool,
    }

    /// A dialled URL and what the feed said it would send first.
    type Dialled = (String, Vec<String>);

    #[derive(Clone, Default)]
    struct Fake {
        wires: Rc<RefCell<Vec<Rc<RefCell<Wire>>>>>,
        dialled: Rc<RefCell<Vec<Dialled>>>,
    }

    struct FakeLink(Rc<RefCell<Wire>>);

    impl Link for FakeLink {
        fn poll(&mut self) -> Option<LinkEvent> {
            self.0.borrow_mut().heard.pop_front()
        }
        fn send(&mut self, text: &str) -> bool {
            let mut wire = self.0.borrow_mut();
            if wire.closed {
                return false;
            }
            wire.sent.push(text.to_owned());
            true
        }
        fn close(&mut self) {
            self.0.borrow_mut().closed = true;
        }
    }

    impl Dialer for Fake {
        type Link = FakeLink;
        fn dial(&self, url: &str, sends: &[String]) -> Result<FakeLink, String> {
            self.dialled
                .borrow_mut()
                .push((url.to_owned(), sends.to_vec()));
            let wire = Rc::new(RefCell::new(Wire::default()));
            self.wires.borrow_mut().push(Rc::clone(&wire));
            Ok(FakeLink(wire))
        }
    }

    impl Fake {
        fn wire(&self, index: usize) -> Rc<RefCell<Wire>> {
            Rc::clone(&self.wires.borrow()[index])
        }
        fn hear(&self, index: usize, event: LinkEvent) {
            self.wire(index).borrow_mut().heard.push_back(event);
        }
    }

    fn session(keepalive: Keepalive) -> Session {
        Session {
            url: "wss://venue.test/ws".to_owned(),
            host: "venue.test".to_owned(),
            port: 443,
            subscribe: vec!["sub-a".to_owned(), "sub-b".to_owned()],
            after: None,
            max_data_silence: Duration::from_secs(60),
            keepalive,
        }
    }

    struct Run {
        links: Vec<bool>,
        frames: Vec<String>,
        keep: bool,
    }

    fn step(feed: &mut Feed<Fake>, now: Instant, run: &mut Run) {
        let keep = run.keep;
        let links = &mut run.links;
        let frames = &mut run.frames;
        feed.step(now, &mut |up| links.push(up), &mut |frame| {
            frames.push(frame.text().unwrap_or("<bin>").to_owned());
            keep
        });
    }

    fn new_run() -> Run {
        Run {
            links: vec![],
            frames: vec![],
            keep: true,
        }
    }

    #[test]
    fn it_subscribes_once_open_and_hands_on_data() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        assert_eq!(fake.dialled.borrow()[0].0, "wss://venue.test/ws");
        assert!(fake.wire(0).borrow().sent.is_empty(), "nothing before open");
        fake.hear(0, LinkEvent::Open);
        fake.hear(0, LinkEvent::Text("tick".to_owned()));
        fake.hear(0, LinkEvent::Binary(b"bin".to_vec()));
        step(&mut feed, t0, &mut run);
        assert_eq!(fake.wire(0).borrow().sent, ["sub-a", "sub-b"]);
        assert_eq!(run.links, [true]);
        assert_eq!(run.frames, ["tick", "bin"]);
    }

    #[test]
    fn a_dropped_socket_reconnects_after_a_backoff_that_grows() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        fake.hear(0, LinkEvent::Closed);
        step(&mut feed, t0, &mut run);
        assert_eq!(run.links, [true, false]);
        step(&mut feed, t0 + Duration::from_millis(500), &mut run);
        assert_eq!(fake.wires.borrow().len(), 1, "not before the backoff");
        step(&mut feed, t0 + Duration::from_secs(2), &mut run);
        assert_eq!(fake.wires.borrow().len(), 2);
        fake.hear(1, LinkEvent::Closed);
        let t1 = t0 + Duration::from_secs(2);
        step(&mut feed, t1, &mut run);
        step(&mut feed, t1 + Duration::from_millis(1_500), &mut run);
        assert_eq!(fake.wires.borrow().len(), 2, "the second wait is longer");
        step(&mut feed, t1 + Duration::from_secs(3), &mut run);
        assert_eq!(fake.wires.borrow().len(), 3);
    }

    #[test]
    fn a_socket_that_never_opens_is_given_up_on() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        step(&mut feed, t0 + CONNECT_TIMEOUT, &mut run);
        assert!(fake.wire(0).borrow().closed);
        assert!(run.links.is_empty());
    }

    #[test]
    fn a_quiet_text_keepalive_socket_is_pinged_and_dropped_without_a_pong() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let keepalive = Keepalive::Text {
            ping: "ping",
            pong: "pong",
        };
        let mut feed = Feed::new(fake.clone(), &session(keepalive), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        step(&mut feed, t0, &mut run);
        step(&mut feed, t0 + PING_AFTER, &mut run);
        assert_eq!(fake.wire(0).borrow().sent.last().unwrap(), "ping");
        fake.hear(0, LinkEvent::Text("pong".to_owned()));
        step(&mut feed, t0 + PING_AFTER, &mut run);
        assert!(run.frames.is_empty(), "a pong is not data");
        let later = t0 + PING_AFTER * 2;
        step(&mut feed, later, &mut run);
        step(&mut feed, later + PONG_TIMEOUT, &mut run);
        assert!(fake.wire(0).borrow().closed);
        assert_eq!(run.links, [true, false]);
    }

    #[test]
    fn a_silent_feed_is_reconnected() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        step(&mut feed, t0, &mut run);
        step(&mut feed, t0 + Duration::from_secs(61), &mut run);
        assert!(fake.wire(0).borrow().closed);
    }

    #[test]
    fn a_beat_goes_out_on_schedule_however_busy() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let keepalive = Keepalive::Beat {
            ping: r#"{"ping":1}"#,
            pong: r#"{"echo_req":{"ping""#,
            every: Duration::from_secs(30),
        };
        let mut feed = Feed::new(fake.clone(), &session(keepalive), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Text("data".to_owned()));
        step(&mut feed, t0 + Duration::from_secs(30), &mut run);
        assert_eq!(fake.wire(0).borrow().sent.last().unwrap(), r#"{"ping":1}"#);
    }

    #[test]
    fn changes_go_out_on_the_open_socket_and_a_reconnect_asks_for_the_latest_set() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let changes = Changes::default();
        let mut feed = Feed::new(
            fake.clone(),
            &session(Keepalive::Frame),
            Some(changes.clone()),
            t0,
        );
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        step(&mut feed, t0, &mut run);
        changes.change(vec!["sub-c".to_owned()], vec!["+c".to_owned()]);
        step(&mut feed, t0, &mut run);
        assert_eq!(fake.wire(0).borrow().sent, ["sub-a", "sub-b", "+c"]);
        fake.hear(0, LinkEvent::Closed);
        step(&mut feed, t0, &mut run);
        step(&mut feed, t0 + Duration::from_secs(5), &mut run);
        assert_eq!(fake.dialled.borrow()[1].1, ["sub-c"]);
        fake.hear(1, LinkEvent::Open);
        step(&mut feed, t0 + Duration::from_secs(5), &mut run);
        assert_eq!(fake.wire(1).borrow().sent, ["sub-c"]);
    }

    #[test]
    fn what_a_gate_holds_back_goes_out_once_the_server_has_said_so_on_every_connection() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut session = session(Keepalive::Frame);
        session.after = Some(Gate {
            awaits: "AUTHORIZED",
            then: vec!["open".to_owned()],
        });
        let mut feed = Feed::new(fake.clone(), &session, None, t0);
        let mut run = new_run();
        for (index, at) in [(0, t0), (1, t0 + Duration::from_secs(5))] {
            step(&mut feed, at, &mut run);
            fake.hear(index, LinkEvent::Open);
            fake.hear(index, LinkEvent::Text("hello".to_owned()));
            step(&mut feed, at, &mut run);
            assert_eq!(fake.wire(index).borrow().sent, ["sub-a", "sub-b"]);
            for _ in 0..2 {
                fake.hear(index, LinkEvent::Text("AUTHORIZED".to_owned()));
            }
            step(&mut feed, at, &mut run);
            assert_eq!(fake.wire(index).borrow().sent, ["sub-a", "sub-b", "open"]);
            fake.hear(index, LinkEvent::Closed);
            step(&mut feed, at, &mut run);
        }
        assert_eq!(run.frames.len(), 6, "the listener hears it all");
    }

    #[test]
    fn a_compressing_server_is_read_as_text_and_its_ping_answered() {
        use std::io::Write;
        let gzip = |text: &str| {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(text.as_bytes()).unwrap();
            LinkEvent::Binary(encoder.finish().unwrap())
        };
        let fake = Fake::default();
        let t0 = Instant::now();
        let keepalive = Keepalive::Gzipped {
            ping: "Ping",
            pong: "Pong",
        };
        let mut feed = Feed::new(fake.clone(), &session(keepalive), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        fake.hear(0, gzip("Ping"));
        fake.hear(0, LinkEvent::Binary(b"not gzip".to_vec()));
        fake.hear(0, gzip("tick"));
        step(&mut feed, t0, &mut run);
        assert_eq!(fake.wire(0).borrow().sent.last().unwrap(), "Pong");
        assert_eq!(run.frames, ["tick"]);
    }

    #[test]
    fn a_conversation_ends_with_its_answer_or_says_why_it_has_none() {
        let ask = |events: &[LinkEvent]| {
            let wire = ThreadWire::default();
            wire.0.lock().0.extend(events.iter().cloned());
            converse(
                wire,
                &session(Keepalive::Frame),
                Duration::from_millis(50),
                &mut |text| text == "answer",
            )
        };
        let text = |text: &str| LinkEvent::Text(text.to_owned());
        assert_eq!(
            ask(&[LinkEvent::Open, text("other"), text("answer")]),
            Ok(())
        );
        assert_eq!(
            ask(&[LinkEvent::Open, LinkEvent::Closed]),
            Err(Unanswered::Unreachable)
        );
        assert_eq!(ask(&[LinkEvent::Open]), Err(Unanswered::Silent));
    }

    #[test]
    fn a_listener_that_is_done_closes_the_socket_and_ends_the_feed() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        run.keep = false;
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        fake.hear(0, LinkEvent::Text("last".to_owned()));
        step(&mut feed, t0, &mut run);
        assert!(fake.wire(0).borrow().closed);
        assert!(!feed.is_done(), "waits for the server's close");
        fake.hear(0, LinkEvent::Closed);
        step(&mut feed, t0, &mut run);
        assert!(feed.is_done());
        assert_eq!(fake.wires.borrow().len(), 1, "never reconnects");
    }

    #[test]
    fn stop_closes_and_finishes_after_the_close_wait_at_most() {
        let fake = Fake::default();
        let t0 = Instant::now();
        let mut feed = Feed::new(fake.clone(), &session(Keepalive::Frame), None, t0);
        let mut run = new_run();
        step(&mut feed, t0, &mut run);
        fake.hear(0, LinkEvent::Open);
        step(&mut feed, t0, &mut run);
        feed.stop(t0, &mut |up| run.links.push(up));
        assert_eq!(run.links, [true, false]);
        step(&mut feed, t0 + CLOSE_WAIT, &mut run);
        assert!(feed.is_done());
    }

    /// A link shared across threads, for the blocking entry point.
    #[derive(Clone, Default)]
    struct ThreadWire(Arc<SpinLock<(VecDeque<LinkEvent>, Vec<String>)>>);

    impl Link for ThreadWire {
        fn poll(&mut self) -> Option<LinkEvent> {
            self.0.lock().0.pop_front()
        }
        fn send(&mut self, text: &str) -> bool {
            self.0.lock().1.push(text.to_owned());
            true
        }
        fn close(&mut self) {
            self.0.lock().0.push_back(LinkEvent::Closed);
        }
    }

    impl Dialer for ThreadWire {
        type Link = ThreadWire;
        fn dial(&self, _: &str, _: &[String]) -> Result<ThreadWire, String> {
            Ok(self.clone())
        }
    }

    #[test]
    fn the_blocking_run_reads_until_shutdown() {
        let wire = ThreadWire::default();
        wire.0.lock().0.extend([
            LinkEvent::Open,
            LinkEvent::Text("one".to_owned()),
            LinkEvent::Text("two".to_owned()),
        ]);
        let shutdown = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(SpinLock::new(Vec::new()));
        let thread = {
            let (wire, shutdown, seen) = (wire.clone(), Arc::clone(&shutdown), Arc::clone(&seen));
            std::thread::spawn(move || {
                run(wire, &session(Keepalive::Frame), &shutdown, |text| {
                    seen.lock().push(text.to_owned());
                    true
                });
            })
        };
        let started = Instant::now();
        while seen.lock().len() < 2 && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        shutdown.store(true, Ordering::Release);
        thread.join().unwrap();
        assert_eq!(*seen.lock(), ["one", "two"]);
        assert_eq!(wire.0.lock().1, ["sub-a", "sub-b"]);
    }
}
