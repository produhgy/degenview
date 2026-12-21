//! `service::net::http` in the browser build: the same functions as `http.rs`, sent through the
//! relay (`degenview_net_web`) instead of ureq. Retry, `Retry-After` and the caller's `Turn` are
//! kept here as there; the transport is a synchronous XHR, so these run on worker threads only,
//! never on the frame (docs/web-networking.md).

use crate::i18n::tr;
use degenview_market::ports::http::{Error as PortError, Request};
use degenview_net_web::http::{Transport, WebHttp};
use degenview_net_web::relay::Answered;
use degenview_net_web::web::Xhr;
use std::time::Duration;

/// The most a body may hold unless the caller asks for more.
pub(in crate::service) const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;
const MOST_RETRY_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retry {
    /// The caller owns backoff, or another request would exceed a provider's limit.
    Never,
    /// One extra attempt for transport failures and 408/425/429/5xx responses.
    Transient,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("HTTP {0}")]
    Status(u16),
    #[error("{}", body_too_large(.0))]
    BodyTooLarge(u64),
    #[error("{0}")]
    Network(String),
}

fn body_too_large(limit: &u64) -> String {
    tr!("response exceeds {limit} bytes", limit = limit)
}

impl Error {
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Status(408 | 425 | 429 | 500..=599) | Self::Network(_)
        )
    }
}

impl From<PortError> for Error {
    fn from(error: PortError) -> Self {
        match error {
            PortError::Status(code) => Self::Status(code),
            PortError::BodyTooLarge(limit) => Self::BodyTooLarge(limit),
            PortError::Network(detail) => Self::Network(detail),
        }
    }
}

/// Whose turn a request waits for, and what it is told of the answer: as in `http.rs`.
pub trait Turn {
    fn take(&self) -> Result<(), Error>;
    fn answered(&self, header: &dyn Fn(&str) -> Option<String>);
    fn refused(&self, status: u16, retry_after: Option<Duration>);
}

pub struct AnyTurn;

impl Turn for AnyTurn {
    fn take(&self) -> Result<(), Error> {
        Ok(())
    }
    fn answered(&self, _header: &dyn Fn(&str) -> Option<String>) {}
    fn refused(&self, _status: u16, _retry_after: Option<Duration>) {}
}

pub struct Raw {
    pub status: u16,
    pub body: String,
    pub set_cookies: Vec<String>,
}

fn relay() -> WebHttp<Xhr> {
    degenview_net_web::web::web_http()
}

fn exchange(
    transport: &WebHttp<impl Transport>,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    max_body_bytes: u64,
    binary: bool,
) -> Result<Answered, Error> {
    let request = Request::get(url)
        .headers(headers)
        .max_body_bytes(max_body_bytes);
    Ok(transport.exchange(method, &request, body, binary)?)
}

fn retry_after_of(value: Option<&str>) -> Option<Duration> {
    value
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// The GET loop: a turn per attempt, one retry of a failure that may pass, `Retry-After` heeded
/// up to five seconds.
fn get_answer(
    url: &str,
    headers: &[(&str, &str)],
    retry: Retry,
    max_body_bytes: u64,
    turn: &dyn Turn,
    binary: bool,
) -> Result<Answered, Error> {
    let transport = relay();
    let attempts = if retry == Retry::Transient { 2 } else { 1 };
    let mut last = Error::Network("no attempt".to_owned());
    for attempt in 0..attempts {
        turn.take()?;
        let (outcome, retry_after) =
            match exchange(&transport, "GET", url, headers, None, max_body_bytes, binary) {
                Ok(answered) => {
                    turn.answered(&|name| answered.header(name).map(str::to_owned));
                    if answered.status >= 400 {
                        let retry_after = answered.header("retry-after").map(str::to_owned);
                        if matches!(answered.status, 418 | 429) {
                            turn.refused(answered.status, retry_after_of(retry_after.as_deref()));
                        }
                        (Err(Error::Status(answered.status)), retry_after)
                    } else {
                        (Ok(answered), None)
                    }
                }
                Err(error) => (Err(error), None),
            };
        match outcome {
            Ok(answered) => return Ok(answered),
            Err(error) if error.is_transient() && attempt + 1 < attempts => {
                let wait = match retry_after_of(retry_after.as_deref()) {
                    Some(wait) if wait > MOST_RETRY_WAIT => return Err(error),
                    Some(wait) => wait,
                    None => Duration::from_millis(250),
                };
                std::thread::sleep(wait);
                last = error;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

pub fn get_text(url: &str, headers: &[(&str, &str)], retry: Retry) -> Result<String, Error> {
    get_text_with_limit(url, headers, retry, MAX_BODY_BYTES, &AnyTurn)
}

pub fn head_status(url: &str) -> Result<u16, Error> {
    exchange(&relay(), "HEAD", url, &[], None, MAX_BODY_BYTES, false).map(|a| a.status)
}

pub fn get_text_with_limit(
    url: &str,
    headers: &[(&str, &str)],
    retry: Retry,
    max_body_bytes: u64,
    turn: &dyn Turn,
) -> Result<String, Error> {
    get_answer(url, headers, retry, max_body_bytes, turn, false).map(|answered| answered.body)
}

fn raw(answered: Answered) -> Raw {
    Raw {
        status: answered.status,
        set_cookies: answered.set_cookies(),
        body: answered.body,
    }
}

pub fn get_raw(url: &str, headers: &[(&str, &str)], max_body_bytes: u64) -> Result<Raw, Error> {
    exchange(&relay(), "GET", url, headers, None, max_body_bytes, false).map(raw)
}

pub fn post_json_raw(
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    max_body_bytes: u64,
) -> Result<Raw, Error> {
    let mut headers = headers.to_vec();
    headers.push(("Content-Type", "application/json"));
    exchange(&relay(), "POST", url, &headers, Some(body), max_body_bytes, false).map(raw)
}

/// A GET that returns the body as bytes, for images, through the relay (the page is
/// cross-origin isolated and loads nothing from another origin itself).
pub fn get_bytes(url: &str, max_body_bytes: u64) -> Result<Vec<u8>, Error> {
    get_answer(url, &[], Retry::Transient, max_body_bytes, &AnyTurn, true)
        .map(|answered| answered.bytes.unwrap_or_else(|| answered.body.into_bytes()))
}

/// One GET answered whatever its status, with its headers and the body's bytes: for transports
/// that read `Retry-After` themselves (fx rates, fundamentals). No retry, no turn.
pub(in crate::service) fn get_reply(
    url: &str,
    headers: &[(&str, &str)],
    max_body_bytes: u64,
) -> Result<Answered, Error> {
    exchange(&relay(), "GET", url, headers, None, max_body_bytes, true)
}
