//! `service::net::ws` in the browser build: the feeds' entry points on browser WebSockets
//! (`degenview_net_web::feed`), with the signatures of `ws.rs`, so `service::stream`, the quote
//! engine and `live` call them unchanged. The raw-socket parts of `ws.rs` (`connect`, `dial`,
//! `Health`, `Route`) have no browser meaning: their callers (the custom stream, Postgres import)
//! are native only.

use degenview_market::venue::socket::{Frame, Session};
use degenview_net_web::web::WebDialer;
use std::sync::atomic::AtomicBool;

pub use degenview_net_web::feed::Changes;

pub fn run(session: &Session, shutdown: &AtomicBool, on_text: impl FnMut(&str) -> bool) {
    degenview_net_web::feed::run(WebDialer, session, shutdown, on_text);
}

pub fn run_frames(
    session: &Session,
    shutdown: &AtomicBool,
    on_frame: impl FnMut(Frame<'_>) -> bool,
) {
    degenview_net_web::feed::run_frames(WebDialer, session, shutdown, on_frame);
}

pub fn run_linked(
    session: &Session,
    shutdown: &AtomicBool,
    on_link: impl FnMut(bool),
    on_frame: impl FnMut(Frame<'_>) -> bool,
) {
    degenview_net_web::feed::run_linked(WebDialer, session, shutdown, on_link, on_frame);
}

pub fn run_changing(
    session: &Session,
    changes: &Changes,
    shutdown: &AtomicBool,
    on_link: impl FnMut(bool),
    on_text: impl FnMut(&str) -> bool,
) {
    degenview_net_web::feed::run_changing(WebDialer, session, changes, shutdown, on_link, on_text);
}

/// One exchange over a connection of its own (`degenview_net_web::feed::converse`).
pub fn converse(
    session: &Session,
    deadline: std::time::Duration,
    hear: &mut dyn FnMut(&str) -> bool,
) -> Result<(), degenview_net_web::feed::Unanswered> {
    degenview_net_web::feed::converse(WebDialer, session, deadline, hear)
}

// Raw TCP sockets: present so their callers build, refused at run time by `dial` (no TCP in a page).
pub use super::ws_native::{Health, Route, configure, dial, set_read_timeout};
