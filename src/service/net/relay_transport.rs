//! ureq in the browser build: a connector whose "connection" is the relay. ureq writes its
//! HTTP/1.1 request into the transport as it would to a socket; when it waits for the answer, the
//! transport reads that request back (`degenview_net_web::h1`), sends it through the relay as one
//! envelope (a synchronous XHR, so on a worker thread only), and hands ureq the relay's answer as
//! HTTP/1.1 bytes. So every agent `agent.rs` builds (LLM calls, webhooks, snapshot uploads, link
//! previews, Alpaca sign-in, custom web sources) works unchanged, through the relay's host list.
//!
//! What it cannot do: stream. The answer arrives whole, so a streamed LLM reply shows at the end.

use degenview_market::ports::http::{Error as PortError, Request};
use degenview_net_web::h1::{self, ParseError};
use std::fmt;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
};

/// The most an answer may hold here (an LLM's longest reply, an image).
const MAX_ANSWER_BYTES: u64 = 32 * 1024 * 1024;

/// No lookup: the relay resolves names. ureq still asks for an address, so it is given one it
/// never dials.
#[derive(Debug)]
pub(super) struct NoLookup;

impl Resolver for NoLookup {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addrs = self.empty();
        let port = uri.port_u16().unwrap_or(443);
        addrs.push(std::net::SocketAddr::from(([0, 0, 0, 0], port)));
        Ok(addrs)
    }
}

#[derive(Debug)]
pub(super) struct RelayConnector;

impl Connector<()> for RelayConnector {
    type Out = RelayTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let scheme = details.uri.scheme_str().unwrap_or("https").to_owned();
        let authority = details
            .uri
            .authority()
            .map(|authority| authority.as_str().to_owned())
            .ok_or(ureq::Error::HostNotFound)?;
        Ok(Some(RelayTransport {
            tls: scheme == "https",
            scheme,
            authority,
            buffers: LazyBuffers::new(64 * 1024, 64 * 1024),
            written: Vec::new(),
            answer: None,
            sent: 0,
        }))
    }
}

pub(super) struct RelayTransport {
    scheme: String,
    authority: String,
    /// The connection stands for TLS to the venue: the relay's request to it is HTTPS.
    tls: bool,
    buffers: LazyBuffers,
    /// The request as ureq wrote it.
    written: Vec<u8>,
    /// The answer as bytes, once the relay gave it.
    answer: Option<Vec<u8>>,
    /// How much of the answer ureq has been given.
    sent: usize,
}

impl fmt::Debug for RelayTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayTransport")
            .field("scheme", &self.scheme)
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

fn io_error(detail: impl Into<String>) -> ureq::Error {
    ureq::Error::Io(std::io::Error::other(detail.into()))
}

impl RelayTransport {
    /// Sends what ureq wrote through the relay and keeps the answer as HTTP/1.1 bytes.
    fn ask(&mut self) -> Result<Vec<u8>, ureq::Error> {
        let request = match h1::parse_request(&self.written) {
            Ok(request) => request,
            Err(ParseError::Incomplete) => return Err(io_error("the request was cut short")),
            Err(ParseError::Malformed(why)) => return Err(io_error(why)),
        };
        let url = request.url(&self.scheme, &self.authority);
        let headers = request.end_to_end_headers();
        let port_request = Request::get(&url)
            .headers(&headers)
            .max_body_bytes(MAX_ANSWER_BYTES);
        let body = (!request.body.is_empty()
            || matches!(request.method.as_str(), "POST" | "PUT" | "PATCH"))
        .then_some(request.body.as_slice());
        let answered = degenview_net_web::web::web_http()
            .exchange_bytes(&request.method, &port_request, body)
            .map_err(|error| match error {
                PortError::BodyTooLarge(_) => ureq::Error::BodyExceedsLimit(MAX_ANSWER_BYTES),
                other => io_error(other.to_string()),
            })?;
        let bytes = answered
            .bytes
            .clone()
            .unwrap_or_else(|| answered.body.clone().into_bytes());
        Ok(h1::format_response(
            answered.status,
            &answered.headers,
            &bytes,
        ))
    }
}

impl Transport for RelayTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, _timeout: NextTimeout) -> Result<(), ureq::Error> {
        let output = &self.buffers.output()[..amount];
        self.written.extend_from_slice(output);
        Ok(())
    }

    fn await_input(&mut self, _timeout: NextTimeout) -> Result<bool, ureq::Error> {
        if self.answer.is_none() {
            self.answer = Some(self.ask()?);
        }
        let answer = self.answer.as_deref().unwrap_or_default();
        let left = &answer[self.sent..];
        if left.is_empty() {
            return Ok(false);
        }
        let space = self.buffers.input_append_buf();
        let amount = left.len().min(space.len());
        space[..amount].copy_from_slice(&left[..amount]);
        self.buffers.input_appended(amount);
        self.sent += amount;
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        // One request per "connection": never pooled for a second.
        self.answer.is_none()
    }

    fn is_tls(&self) -> bool {
        self.tls
    }
}
