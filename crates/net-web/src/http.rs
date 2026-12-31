//! The `Http` port in a browser: every request goes to the relay as one envelope
//! ([`crate::relay::Envelope`]) and comes back as the venue's status, headers and body.
//!
//! The port is blocking, as upstream's venues are written. On wasm the transport is a synchronous
//! XHR, which a browser allows in a Web Worker (where the app's worker threads run once wasm
//! threads are on) and still allows, with a console warning, on the page's thread.

use crate::pace;
use crate::relay::{Answered, Envelope, RelayConfig, read_reply};
use crate::sleep::sleep;
use degenview_market::ports::http::{Answer, Error, Http, Request, Retry};
use std::time::Duration;
use web_time::Instant;

/// The most a body may hold unless the request asks for more: the app's own limit.
pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// The wait before the one retry of a failure that may pass.
const RETRY_AFTER: Duration = Duration::from_millis(500);
/// The longest a request waits for a host's pause to end; one paused longer fails at once.
const MOST_PAUSE_WAIT: Duration = Duration::from_secs(5);

/// How an envelope reaches the relay: a POST of `text/plain`, answered with the relay's status and
/// text. `web::Xhr` in a browser, a fake in tests.
pub trait Transport: Send + Sync {
    fn post(&self, endpoint: &str, envelope: &str) -> (u16, String);

    /// A bare GET from the browser itself to a venue that answers any origin, with no header of
    /// its own, so no preflight. The status and body, or `None` when no answer came.
    fn get_direct(&self, _url: &str) -> Option<(u16, String)> {
        None
    }
}

pub struct WebHttp<T> {
    config: RelayConfig,
    transport: T,
}

impl<T: Transport> WebHttp<T> {
    pub fn new(config: RelayConfig, transport: T) -> Self {
        Self { config, transport }
    }

    fn send(
        &self,
        method: &str,
        request: &Request<'_>,
        body: Option<&str>,
    ) -> Result<Answered, Error> {
        self.send_as(method, request, body, false)
    }

    /// One request and its answer, whatever the status: no pacing, no retry. For the app's
    /// `service::net::http` on wasm, which keeps its own retry and turn-taking (`Turn`) above it.
    pub fn exchange(
        &self,
        method: &str,
        request: &Request<'_>,
        body: Option<&str>,
        binary: bool,
    ) -> Result<Answered, Error> {
        self.send_as(method, request, body, binary)
    }

    /// One request with a body of any bytes, answered as bytes, whatever the status: what an
    /// HTTP/1.1 transport (`h1`) needs. No pacing, no retry.
    pub fn exchange_bytes(
        &self,
        method: &str,
        request: &Request<'_>,
        body: Option<&[u8]>,
    ) -> Result<Answered, Error> {
        let encoded = body.map(crate::relay::encode_base64);
        self.send_envelope(method, request, None, encoded, true)
    }

    fn send_as(
        &self,
        method: &str,
        request: &Request<'_>,
        body: Option<&str>,
        binary: bool,
    ) -> Result<Answered, Error> {
        self.send_envelope(method, request, body, None, binary)
    }

    fn send_envelope(
        &self,
        method: &str,
        request: &Request<'_>,
        body: Option<&str>,
        body_base64: Option<String>,
        binary: bool,
    ) -> Result<Answered, Error> {
        let limit = request.max_body_bytes.unwrap_or(MAX_BODY_BYTES);
        let mut headers: Vec<(&str, &str)> = request.headers.to_vec();
        if (body.is_some() || body_base64.is_some())
            && !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("Content-Type", "application/json"));
        }
        let url = crate::relay::mirrored(request.url);
        // Asked first: the relay's Cloudflare addresses are refused there (HTTP 403).
        if method == "GET"
            && !binary
            && crate::relay::answers_browsers(&url)
            && let Some((status, body)) = self.transport.get_direct(&url)
        {
            if body.len() as u64 > limit {
                return Err(Error::BodyTooLarge(limit));
            }
            return Ok(Answered {
                status,
                headers: Vec::new(),
                body,
                bytes: None,
            });
        }
        let envelope = Envelope {
            method,
            url: &url,
            headers,
            body,
            body_base64,
            max_body_bytes: limit,
            token: self.config.token.as_deref(),
            binary,
        };
        let text =
            serde_json::to_string(&envelope).map_err(|error| Error::Network(error.to_string()))?;
        let (status, reply) = self.transport.post(&self.config.http_endpoint(), &text);
        let answered = read_reply(status, &reply)?;
        let size = answered
            .bytes
            .as_ref()
            .map_or(answered.body.len(), Vec::len);
        if size as u64 > limit {
            return Err(Error::BodyTooLarge(limit));
        }
        Ok(answered)
    }

    /// Waits for the request's turn on its host's schedule.
    fn take_turn(&self, request: &Request<'_>) {
        let Some(pace) = request.pace else { return };
        let limiter = pace::limiter(pace);
        if pace::waits(pace) {
            let wait = limiter.reserve(Instant::now(), pace::weight(pace));
            if !wait.is_zero() {
                sleep(wait);
            }
        } else {
            limiter.count(Instant::now(), pace::weight(pace));
        }
    }

    /// Waits out a short pause of the host, or fails as the refusal that began it did.
    fn heed_pause(request: &Request<'_>) -> Result<(), Error> {
        let Some(pause) = request.pace.and_then(pace::pause) else {
            return Ok(());
        };
        match pause.left(Instant::now()) {
            Some((left, status)) if left > MOST_PAUSE_WAIT => Err(Error::Status(status)),
            Some((left, _)) => {
                sleep(left);
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn note_refusal(request: &Request<'_>, answered: &Answered) {
        if !matches!(answered.status, 418 | 429) {
            return;
        }
        let Some(pause) = request.pace.and_then(pace::pause) else {
            return;
        };
        let wait = answered
            .header("retry-after")
            .and_then(|seconds| seconds.trim().parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(if answered.status == 418 {
                120
            } else {
                60
            }));
        pause.refused(Instant::now(), answered.status, wait);
    }
}

fn answer(answered: Answered) -> Answer {
    Answer {
        status: answered.status,
        set_cookies: answered.set_cookies(),
        body: answered.body,
    }
}

impl<T: Transport> Http for WebHttp<T> {
    fn get(&self, request: &Request<'_>) -> Result<String, Error> {
        self.take_turn(request);
        let attempts = match request.retry {
            Retry::Never => 1,
            Retry::Transient => 2,
        };
        let mut last = Error::Network("no attempt".to_owned());
        for attempt in 0..attempts {
            if attempt > 0 {
                sleep(RETRY_AFTER);
            }
            Self::heed_pause(request)?;
            let outcome = self.send("GET", request, None).and_then(|answered| {
                Self::note_refusal(request, &answered);
                if (200..300).contains(&answered.status) {
                    Ok(answered.body)
                } else {
                    Err(Error::Status(answered.status))
                }
            });
            match outcome {
                Ok(body) => return Ok(body),
                Err(error) if error.is_transient() => last = error,
                Err(error) => return Err(error),
            }
        }
        Err(last)
    }

    /// The bytes of a successful answer to a GET (a file, or an image: a coin's logo, a venue's icon). The
    /// page is cross-origin isolated, so it loads nothing from another origin itself; this goes
    /// through the relay like every other request.
    fn get_bytes(&self, request: &Request<'_>) -> Result<Vec<u8>, Error> {
        self.take_turn(request);
        Self::heed_pause(request)?;
        let answered = self.send_as("GET", request, None, true)?;
        if !(200..300).contains(&answered.status) {
            return Err(Error::Status(answered.status));
        }
        Ok(answered.bytes.unwrap_or_else(|| answered.body.into_bytes()))
    }

    fn get_raw(&self, request: &Request<'_>) -> Result<Answer, Error> {
        self.take_turn(request);
        self.send("GET", request, None).map(answer)
    }

    fn post_json(&self, request: &Request<'_>, body: &str) -> Result<Answer, Error> {
        self.take_turn(request);
        self.send("POST", request, Some(body)).map(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spin::SpinLock;
    use std::collections::VecDeque;

    /// Answers from a script and keeps what it was sent.
    #[derive(Default)]
    struct Scripted {
        replies: SpinLock<VecDeque<(u16, String)>>,
        sent: SpinLock<Vec<(String, serde_json::Value)>>,
    }

    impl Scripted {
        fn with(replies: &[(u16, &str)]) -> Self {
            let scripted = Self::default();
            scripted
                .replies
                .lock()
                .extend(replies.iter().map(|&(s, t)| (s, t.to_owned())));
            scripted
        }
    }

    /// A browser that reaches venues itself with `direct`, and the relay otherwise.
    struct Browser<'a> {
        relay: &'a Scripted,
        direct: Option<(u16, &'static str)>,
        asked: SpinLock<Vec<String>>,
    }

    impl Transport for &Browser<'_> {
        fn post(&self, endpoint: &str, envelope: &str) -> (u16, String) {
            self.relay.post(endpoint, envelope)
        }

        fn get_direct(&self, url: &str) -> Option<(u16, String)> {
            self.asked.lock().push(url.to_owned());
            self.direct.map(|(status, body)| (status, body.to_owned()))
        }
    }

    fn ask(browser: &Browser<'_>, url: &str) -> Result<String, Error> {
        let config = RelayConfig {
            base_url: "https://relay.test".to_owned(),
            token: Some("tok".to_owned()),
            relayed_socket_hosts: vec![],
        };
        WebHttp::new(config, browser).get(&Request::get(url).retry(Retry::Never))
    }

    #[test]
    fn binance_market_data_is_asked_from_the_browser_and_not_the_relay() {
        const KLINES: &str = "https://api.binance.com/api/v3/klines?symbol=BTCUSDT";
        let relay = Scripted::default();
        let mut browser = Browser {
            relay: &relay,
            direct: Some((200, "[1]")),
            asked: SpinLock::default(),
        };
        assert_eq!(ask(&browser, KLINES).unwrap(), "[1]");
        assert_eq!(
            *browser.asked.lock(),
            ["https://data-api.binance.vision/api/v3/klines?symbol=BTCUSDT"]
        );
        // The venue's own refusal is the answer; the relay is not asked for a second one.
        browser.direct = Some((429, ""));
        assert_eq!(ask(&browser, KLINES), Err(Error::Status(429)));
        assert!(relay.sent.lock().is_empty());
    }

    #[test]
    fn the_relay_answers_when_the_browser_cannot_and_for_every_other_venue() {
        let relay = Scripted::with(&[
            (200, r#"{"status":200,"body":"relayed"}"#),
            (200, r#"{"status":200,"body":"kraken"}"#),
        ]);
        let browser = Browser {
            relay: &relay,
            direct: None,
            asked: SpinLock::default(),
        };
        let ping = "https://api.binance.com/api/v3/ping";
        assert_eq!(ask(&browser, ping).unwrap(), "relayed");
        assert_eq!(browser.asked.lock().len(), 1);
        let kraken = "https://api.kraken.com/0/public/OHLC";
        assert_eq!(ask(&browser, kraken).unwrap(), "kraken");
        assert_eq!(browser.asked.lock().len(), 1);
    }

    impl Transport for &Scripted {
        fn post(&self, endpoint: &str, envelope: &str) -> (u16, String) {
            self.sent
                .lock()
                .push((endpoint.to_owned(), serde_json::from_str(envelope).unwrap()));
            self.replies
                .lock()
                .pop_front()
                .unwrap_or((0, String::new()))
        }
    }

    fn http(scripted: &Scripted) -> WebHttp<&Scripted> {
        WebHttp::new(
            RelayConfig {
                base_url: "https://relay.test".to_owned(),
                token: Some("tok".to_owned()),
                relayed_socket_hosts: vec![],
            },
            scripted,
        )
    }

    #[test]
    fn a_get_travels_as_an_envelope_with_its_headers_limit_and_token() {
        let scripted = Scripted::with(&[(200, r#"{"status":200,"headers":[],"body":"[1,2]"}"#)]);
        let body = http(&scripted)
            .get(
                &Request::get("https://api.kraken.com/0/public/OHLC")
                    .headers(&[("Cookie", "A=1")])
                    .max_body_bytes(99),
            )
            .unwrap();
        assert_eq!(body, "[1,2]");
        let sent = scripted.sent.lock();
        assert_eq!(sent[0].0, "https://relay.test/relay/http");
        assert_eq!(
            sent[0].1,
            serde_json::json!({
                "method": "GET",
                "url": "https://api.kraken.com/0/public/OHLC",
                "headers": [["Cookie", "A=1"]],
                "max_body_bytes": 99,
                "token": "tok",
            })
        );
    }

    #[test]
    fn a_transient_failure_is_asked_once_more_and_a_refusal_is_not() {
        let scripted = Scripted::with(&[
            (200, r#"{"status":503,"body":""}"#),
            (200, r#"{"status":200,"body":"ok"}"#),
        ]);
        assert_eq!(
            http(&scripted).get(&Request::get("https://h/x")).unwrap(),
            "ok"
        );

        let scripted = Scripted::with(&[(200, r#"{"status":404,"body":""}"#)]);
        assert_eq!(
            http(&scripted).get(&Request::get("https://h/x")),
            Err(Error::Status(404))
        );
        assert_eq!(scripted.sent.lock().len(), 1);

        let scripted = Scripted::with(&[(200, r#"{"status":503,"body":""}"#)]);
        assert_eq!(
            http(&scripted).get(&Request::get("https://h/x").retry(Retry::Never)),
            Err(Error::Status(503))
        );
        assert_eq!(scripted.sent.lock().len(), 1);
    }

    #[test]
    fn binance_spot_market_data_is_asked_of_its_mirror() {
        let scripted = Scripted::with(&[(200, r#"{"status":200,"body":"[]"}"#)]);
        http(&scripted)
            .get(&Request::get(
                "https://api.binance.com/api/v3/klines?symbol=BTCUSDT",
            ))
            .unwrap();
        assert_eq!(
            scripted.sent.lock()[0].1["url"],
            "https://data-api.binance.vision/api/v3/klines?symbol=BTCUSDT"
        );
    }

    #[test]
    fn an_unreachable_relay_is_a_network_failure() {
        let scripted = Scripted::with(&[(0, ""), (0, "")]);
        assert!(matches!(
            http(&scripted).get(&Request::get("https://h/x")),
            Err(Error::Network(_))
        ));
    }

    #[test]
    fn a_raw_get_hands_back_any_status_with_its_cookies() {
        let scripted = Scripted::with(&[(
            200,
            r#"{"status":404,"headers":[["set-cookie","A3=d; Path=/"]],"body":"x"}"#,
        )]);
        let answer = http(&scripted)
            .get_raw(&Request::get("https://fc.yahoo.com"))
            .unwrap();
        assert_eq!(answer.status, 404);
        assert_eq!(answer.set_cookies, ["A3=d; Path=/"]);
    }

    #[test]
    fn a_post_says_its_body_is_json_unless_told_otherwise() {
        let scripted = Scripted::with(&[(200, r#"{"status":200,"body":"{}"}"#)]);
        http(&scripted)
            .post_json(
                &Request::get("https://api.hyperliquid.xyz/info"),
                r#"{"type":"meta"}"#,
            )
            .unwrap();
        let sent = scripted.sent.lock();
        assert_eq!(sent[0].1["method"], "POST");
        assert_eq!(sent[0].1["body"], r#"{"type":"meta"}"#);
        assert_eq!(
            sent[0].1["headers"],
            serde_json::json!([["Content-Type", "application/json"]])
        );
    }

    #[test]
    fn bytes_are_asked_for_as_binary_and_read_from_base64() {
        let scripted = Scripted::with(&[(200, r#"{"status":200,"body_base64":"iVBORw=="}"#)]);
        let bytes = http(&scripted)
            .get_bytes(&Request::get(
                "https://assets.coingecko.com/coins/images/1/small/bitcoin.png",
            ))
            .unwrap();
        assert_eq!(bytes, [0x89, b'P', b'N', b'G']);
        assert_eq!(scripted.sent.lock()[0].1["binary"], true);
    }

    #[test]
    fn a_byte_body_travels_as_base64_and_comes_back_as_bytes() {
        let scripted =
            Scripted::with(&[(200, r#"{"status":201,"headers":[],"body_base64":"b2s="}"#)]);
        let answered = http(&scripted)
            .exchange_bytes(
                "POST",
                &Request::get("https://api.imgbb.com/1/upload")
                    .headers(&[("Content-Type", "multipart/form-data; boundary=x")]),
                Some(&[0xff, 0xd8]),
            )
            .unwrap();
        assert_eq!(
            (answered.status, answered.bytes.unwrap()),
            (201, b"ok".to_vec())
        );
        let sent = scripted.sent.lock();
        assert_eq!(sent[0].1["body_base64"], "/9g=");
        assert_eq!(sent[0].1["binary"], true);
        assert_eq!(
            sent[0].1["headers"],
            serde_json::json!([["Content-Type", "multipart/form-data; boundary=x"]])
        );
    }

    #[test]
    fn a_body_past_the_limit_is_refused_even_if_the_relay_let_it_through() {
        let scripted = Scripted::with(&[(200, r#"{"status":200,"body":"0123456789"}"#)]);
        assert_eq!(
            http(&scripted).get(&Request::get("https://h/x").max_body_bytes(4)),
            Err(Error::BodyTooLarge(4))
        );
    }
}
