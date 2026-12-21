//! Doji, the assistant that lives in a floating window over the charts.
//!
//! This crate holds what is the same whichever model answers: the conversation and its history, the
//! loop that lets a model call tools, the prompt, and the stream of the user's own Claude Code. It does
//! no I/O. The model, the tools and the process are ports ([`agent::Model`], [`agent::ToolHost`],
//! [`claude`]) that the app implements, so the loop is tested with scripted ones and builds for any
//! target.

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub mod agent;
pub mod chat;
pub mod claude;
pub mod history;
pub mod prompt;
