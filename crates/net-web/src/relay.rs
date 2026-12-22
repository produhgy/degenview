//! What is said to the relay (`web/worker`): where it is, the envelope a request travels in, and
//! which sockets go through it. Pure data, so it is tested without a browser.
//!
//! A request is POSTed to `<base>/relay/http` as `text/plain` holding one JSON envelope. That keeps
//! it a "simple" cross-origin request (no preflight per URL, which would double every candle
//! request) and lets it carry headers a browser refuses to set (`Cookie`, `User-Agent`) and bring
//! back headers a browser refuses to show (`Set-Cookie`).

use degenview_market::ports::http::Error;
use serde::{Deserialize, Serialize};

/// The text a venue's key is replaced with, for the relay to fill in from its own secrets:
/// `{{secret:TIINGO_TOKEN}}`. The relay fills a name only for the hosts it is bound to.
pub fn placeholder(name: &str) -> String {
    format!("{{{{secret:{name}}}}}")
}

/// Whether `text` carries a placeholder, and so must go through the relay to mean anything.
pub fn has_placeholder(text: &str) -> bool {
    text.contains("{{secret:") || text.contains("%7B%7Bsecret:") || text.contains("%7b%7bsecret:")
}

/// Where the relay is and how it knows the page.
#[derive(Clone, Debug, Default)]
pub struct RelayConfig {
    /// The relay's origin, without a trailing slash: `https://charts.example.com`. Empty for the
    /// page's own origin, when the app and the relay are served by one Worker.
    pub base_url: String,
    /// Sent as `x-relay-token` (and `?token=` on a socket, which can carry no header) when the
    /// relay is not behind Cloudflare Access. `None` behind Access: its cookie goes along by itself.
    pub token: Option<String>,
    /// Hosts whose sockets go through the relay although nothing in them is secret: a venue that
    /// refuses a browser's `Origin`. Sockets that carry a placeholder always do.
    pub relayed_socket_hosts: Vec<String>,
}

impl RelayConfig {
    pub fn http_endpoint(&self) -> String {
        format!("{}/relay/http", self.base_url)
    }

    /// The address a browser WebSocket dials for a venue's `url`: the venue itself, or the relay
    /// when the socket's address or what it sends holds a key, or its host is listed.
    pub fn socket_url(&self, url: &str, sends: &[String]) -> String {
        let url = &*mirrored(url);
        let relayed = has_placeholder(url)
            || sends.iter().any(|message| has_placeholder(message))
            || host_of(url).is_some_and(|host| {
                self.relayed_socket_hosts
                    .iter()
                    .any(|listed| listed.eq_ignore_ascii_case(host))
            });
        if !relayed {
            return url.to_owned();
        }
        let base = if self.base_url.is_empty() {
            String::new()
        } else {
            self.base_url
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1)
        };
        let mut relayed = format!("{base}/relay/ws?url={}", encode_component(url));
        if let Some(token) = &self.token {
            relayed.push_str("&token=");
            relayed.push_str(&encode_component(token));
        }
        relayed
    }
}

/// Binance's spot API, as its market-data-only mirror where it has one. `api.binance.com` and
/// `stream.binance.com` refuse US addresses (HTTP 451), and so they refuse a US user's browser and
/// the relay's Cloudflare egress near them. Binance serves the same public market data, with no
/// key, from `data-api.binance.vision` and `data-stream.binance.vision`, which it does not
/// restrict. Only the endpoints the mirror serves are moved; anything else (an account call) is
/// left as it was. Futures (`fapi`, `fstream`) have no mirror.
pub fn binance_mirror(url: &str) -> Option<String> {
    const REST: &str = "https://api.binance.com/api/v3/";
    const MIRRORED: &[&str] = &[
        "aggTrades",
        "avgPrice",
        "depth",
        "exchangeInfo",
        "klines",
        "ping",
        "ticker",
        "trades",
        "time",
        "uiKlines",
    ];
    if let Some(rest) = url.strip_prefix(REST) {
        let endpoint = rest.split(['?', '/']).next().unwrap_or("");
        return MIRRORED
            .contains(&endpoint)
            .then(|| format!("https://data-api.binance.vision/api/v3/{rest}"));
    }
    for socket in [
        "wss://stream.binance.com:9443/",
        "wss://stream.binance.com:443/",
        "wss://stream.binance.com/",
    ] {
        if let Some(rest) = url.strip_prefix(socket) {
            return Some(format!("wss://data-stream.binance.vision/{rest}"));
        }
    }
    None
}

/// `url`, moved to its unrestricted mirror where it has one ([`binance_mirror`]).
pub fn mirrored(url: &str) -> std::borrow::Cow<'_, str> {
    match binance_mirror(url) {
        Some(moved) => std::borrow::Cow::Owned(moved),
        None => std::borrow::Cow::Borrowed(url),
    }
}

/// Whether the page asks `url`'s host itself instead of through the relay: Binance's market-data
/// mirror answers any origin (`Access-Control-Allow-Origin: *`) and refuses Cloudflare Workers.
pub fn answers_browsers(url: &str) -> bool {
    url.starts_with("https://data-api.binance.vision/")
}

/// The host of an absolute URL, without port or credentials.
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| &h[1..])?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then_some(host)
}

/// `encodeURIComponent`.
pub fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// One request, as the relay is asked to make it.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Envelope<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(&'a str, &'a str)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<&'a str>,
    /// A body that is not text (an image upload), as base64; in place of `body`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_base64: Option<String>,
    /// The most the venue's body may hold; the relay stops reading past it.
    pub max_body_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<&'a str>,
    /// Bring the body back as base64 (`body_base64`): an image, not text.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

/// The relay's answer: the venue's, or why there is none.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Reply {
    Answer {
        status: u16,
        #[serde(default)]
        headers: Vec<(String, String)>,
        #[serde(default)]
        body: String,
        #[serde(default)]
        body_base64: Option<String>,
    },
    Refused {
        error: String,
        #[serde(default)]
        limit: Option<u64>,
        #[serde(default)]
        detail: Option<String>,
    },
}

/// The venue's answer, with its headers by name (lower case, as the relay writes them).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answered {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The body's bytes, when it was asked for as binary.
    pub bytes: Option<Vec<u8>>,
}

impl Answered {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| value.clone())
            .collect()
    }
}

/// Reads what the relay sent back: `relay_status` is the status of the POST to the relay itself.
pub fn read_reply(relay_status: u16, text: &str) -> Result<Answered, Error> {
    if relay_status == 0 {
        return Err(Error::Network("the relay could not be reached".to_owned()));
    }
    match serde_json::from_str::<Reply>(text) {
        Ok(Reply::Answer {
            status,
            headers,
            body,
            body_base64,
        }) => Ok(Answered {
            status,
            headers: headers
                .into_iter()
                .map(|(key, value)| (key.to_ascii_lowercase(), value))
                .collect(),
            body,
            bytes: match body_base64 {
                Some(encoded) => Some(decode_base64(&encoded).ok_or_else(|| {
                    Error::Network("relay sent a body that is not base64".to_owned())
                })?),
                None => None,
            },
        }),
        Ok(Reply::Refused {
            error,
            limit,
            detail,
        }) => Err(match (error.as_str(), limit) {
            ("too_large", Some(limit)) => Error::BodyTooLarge(limit),
            _ => Error::Network(match detail {
                Some(detail) => format!("relay: {error}: {detail}"),
                None => format!("relay: {error}"),
            }),
        }),
        Err(_) => Err(Error::Network(format!(
            "relay answered HTTP {relay_status} without an envelope"
        ))),
    }
}

/// Standard base64 with padding, as the relay's `atob` reads it.
pub fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Standard base64 (with or without padding), as the relay's `btoa` writes it.
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        Some(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let bytes = text.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, &byte) in chunk.iter().enumerate() {
            acc |= value(byte)? << (18 - 6 * i);
        }
        let produced = chunk.len() - 1;
        out.extend_from_slice(&acc.to_be_bytes()[1..=produced]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> RelayConfig {
        RelayConfig {
            base_url: "https://charts.example.com".to_owned(),
            token: Some("t/k".to_owned()),
            relayed_socket_hosts: vec!["ws.bitstamp.net".to_owned()],
        }
    }

    #[test]
    fn a_public_socket_is_dialled_directly() {
        let url = "wss://stream.bybit.com/v5/public/spot";
        assert_eq!(config().socket_url(url, &[]), url);
    }

    #[test]
    fn a_socket_that_sends_a_key_goes_through_the_relay_with_the_token() {
        let sends = vec![format!(
            r#"{{"action":"auth","key":"{}"}}"#,
            placeholder("ALPACA_KEY_ID")
        )];
        assert_eq!(
            config().socket_url("wss://stream.data.alpaca.markets/v2/iex", &sends),
            "wss://charts.example.com/relay/ws?url=wss%3A%2F%2Fstream.data.alpaca.markets%2Fv2%2Fiex&token=t%2Fk"
        );
    }

    #[test]
    fn a_listed_host_goes_through_the_relay_and_the_page_origin_is_the_default() {
        let config = RelayConfig {
            base_url: String::new(),
            token: None,
            ..config()
        };
        assert_eq!(
            config.socket_url("wss://WS.bitstamp.net", &[]),
            "/relay/ws?url=wss%3A%2F%2FWS.bitstamp.net"
        );
    }

    #[test]
    fn binances_public_market_data_moves_to_its_unrestricted_mirror_and_nothing_else_does() {
        assert_eq!(
            binance_mirror("https://api.binance.com/api/v3/klines?symbol=BTCUSDT&interval=1m")
                .unwrap(),
            "https://data-api.binance.vision/api/v3/klines?symbol=BTCUSDT&interval=1m"
        );
        assert_eq!(
            binance_mirror("https://api.binance.com/api/v3/ticker/24hr").unwrap(),
            "https://data-api.binance.vision/api/v3/ticker/24hr"
        );
        assert_eq!(
            binance_mirror("https://api.binance.com/api/v3/account"),
            None
        );
        assert_eq!(
            binance_mirror("https://fapi.binance.com/fapi/v1/klines"),
            None
        );
        assert_eq!(
            config().socket_url(
                "wss://stream.binance.com:9443/stream?streams=btcusdt@kline_1m",
                &[]
            ),
            "wss://data-stream.binance.vision/stream?streams=btcusdt@kline_1m"
        );
        assert_eq!(
            binance_mirror("wss://stream.binance.com/stream?streams=btcusdt@depth@100ms").unwrap(),
            "wss://data-stream.binance.vision/stream?streams=btcusdt@depth@100ms"
        );
    }

    #[test]
    fn hosts_are_read_past_ports_credentials_and_paths() {
        assert_eq!(host_of("https://a.b:9443/x?y"), Some("a.b"));
        assert_eq!(host_of("wss://user:pw@h.io/"), Some("h.io"));
        assert_eq!(host_of("https://[::1]:80/"), Some("::1"));
        assert_eq!(host_of("nonsense"), None);
    }

    #[test]
    fn placeholders_are_seen_encoded_too() {
        assert!(has_placeholder(&placeholder("X")));
        assert!(has_placeholder(
            "/v3/accounts/%7B%7Bsecret:OANDA_ACCOUNT%7D%7D/x"
        ));
        assert!(!has_placeholder("{{timenow}}"));
    }

    #[test]
    fn an_envelope_serializes_as_the_worker_reads_it() {
        let envelope = Envelope {
            method: "GET",
            url: "https://api.binance.com/api/v3/time",
            headers: vec![("Cookie", "A=1")],
            body: None,
            body_base64: None,
            max_body_bytes: 10,
            token: None,
            binary: false,
        };
        assert_eq!(
            serde_json::to_string(&envelope).unwrap(),
            r#"{"method":"GET","url":"https://api.binance.com/api/v3/time","headers":[["Cookie","A=1"]],"max_body_bytes":10}"#
        );
    }

    #[test]
    fn base64_reads_back_what_was_written() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("iVBORw0KGgo").unwrap(), b"\x89PNG\r\n\x1a\n");
        assert_eq!(decode_base64("Z"), None);
        assert_eq!(decode_base64("Zm9v!"), None);
        for sample in [&b""[..], b"f", b"fo", b"foo", b"foob", &[0, 255, 128, 7, 9]] {
            assert_eq!(decode_base64(&encode_base64(sample)).unwrap(), sample);
        }
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        let reply = read_reply(200, r#"{"status":200,"body_base64":"/9j/"}"#).unwrap();
        assert_eq!(reply.bytes.unwrap(), [0xff, 0xd8, 0xff]);
    }

    #[test]
    fn a_reply_is_the_venues_answer_or_the_relays_refusal() {
        let answered = read_reply(
            200,
            r#"{"status":404,"headers":[["Set-Cookie","A=1; Path=/"],["set-cookie","B=2"],["X-MBX-USED-WEIGHT-1M","12"]],"body":"nope"}"#,
        )
        .unwrap();
        assert_eq!(answered.status, 404);
        assert_eq!(answered.set_cookies(), ["A=1; Path=/", "B=2"]);
        assert_eq!(answered.header("x-mbx-used-weight-1m"), Some("12"));
        assert_eq!(
            read_reply(502, r#"{"error":"too_large","limit":5}"#),
            Err(Error::BodyTooLarge(5))
        );
        assert_eq!(
            read_reply(403, r#"{"error":"host_not_allowed","detail":"evil.com"}"#),
            Err(Error::Network(
                "relay: host_not_allowed: evil.com".to_owned()
            ))
        );
        assert!(matches!(read_reply(0, ""), Err(Error::Network(_))));
        assert!(matches!(read_reply(500, "<html>"), Err(Error::Network(_))));
    }
}
