# The network in the browser build

DegenView's venues already reach the network through ports (`degenview_market::ports`): every
request goes through the `Http` trait, every one-off socket question through `Socket`, and every live
feed is a `venue::socket::Session` that `service::net::ws` runs. The browser build keeps all of that
and swaps only the transports underneath. Nothing in `crates/market` changes.

A browser adds four constraints:

- **No sockets of its own.** HTTP is XHR or `fetch`; WebSockets are the browser's, opened and read on
  the event loop of the thread that created them.
- **CORS.** Almost no venue lets a web page read its answers.
- **Hidden headers.** A page can't set `Cookie` or `User-Agent`, and can't read `Set-Cookie`
  (Yahoo hands out its cookie that way).
- **Keys.** Anything the page holds, a script on the page can read. The user's API keys must not
  be there.

So every request goes through a **relay**: a route on the app's own Cloudflare Worker
(`web/worker`). The page is cross-origin isolated (COOP/COEP, for wasm threads), so the relay, the
sync API and images are all served from the app's own origin.

## Pieces

| Where | What |
| --- | --- |
| `crates/net-web` | The ports for wasm: `WebHttp` (Http), `WebSocketAsk` (Socket), `RelayCredentials` (Credentials), `feed::{run, run_frames, run_linked, run_changing, Changes}` and the `Feed` state machine under them, `web::fetch` (non-blocking, for the page's event loop). Plain Rust apart from `src/web`; tested natively. |
| `src/service/net/http_web.rs` | `service::net::http` on wasm: the same functions, through the relay. |
| `src/service/net/ws_web.rs` | `service::net::ws` on wasm: the feeds' entry points on browser WebSockets. |
| `src/service/wiring/mod.rs` | On wasm, the `Socket` and `Credentials` ports come from `crates/net-web`. |
| `web/worker` | The Worker: `/relay/http`, `/relay/ws`, `/relay/config`, `/sync/v1/*` (storage), static assets (hosting). |

## HTTP: the envelope

A request is POSTed to `/relay/http` as `text/plain` holding one JSON document. A `text/plain`
POST is a "simple" request, so the browser sends no CORS preflight (which would double the cost of
every candle request). The envelope also carries headers the browser would refuse to set.

```json
{"method":"GET","url":"https://fc.yahoo.com/","headers":[["Cookie","A3=…"]],"max_body_bytes":8388608,"binary":false}
```

The relay answers `200` with the venue's answer: every header, each `Set-Cookie` as its own pair,
and the body as text, or as `body_base64` when `binary` was set (images).

```json
{"status":404,"headers":[["set-cookie","A3=d; Path=/"],["x-mbx-used-weight-1m","12"]],"body":"…"}
```

If the relay itself refuses, it answers `{"error": "...", "detail"?: "...", "limit"?: n}`:
`host_not_allowed`, `bad_scheme`, `bad_port`, `secret_not_allowed`, `secret_missing`,
`too_large` (which becomes `Error::BodyTooLarge`), `timeout`, `unreachable`, `not_an_image`,
`too_many_redirects` or `unauthorized`. Every other refusal becomes `Error::Network`.

`Http` is a blocking port, so on wasm the transport is a **synchronous XHR**. Browsers allow that
in a Web Worker, which is where the app's background threads run (wasm threads, see the shell's
build contract). The frame never makes one.

Pacing (`Pace`) uses the same numbers as `service::net::rate_limit`. Binance's 418/429 pause and
`Retry-After` are honoured as they are natively.

## Keys: placeholders

`RelayCredentials` never holds a key. It hands a venue `{{secret:TIINGO_TOKEN}}` wherever the key
would go (header, URL or socket message), and the relay writes the real key in on the way out.
Each secret name is bound to its hosts (`web/worker/src/secrets.ts`). A placeholder sent to any
other host is refused, so a compromised page can't send a key somewhere else. At start-up, the app
calls `GET /relay/config` (`web::load_relay_keys`) to learn which secrets the relay holds, by name
only, so Settings can show a venue as configured or not.

| Secret | Hosts |
| --- | --- |
| `ALPACA_KEY_ID`, `ALPACA_SECRET` | data/paper-api/api.alpaca.markets, stream.data.alpaca.markets |
| `OANDA_TOKEN` (+ `OANDA_ACCOUNT` var) | api-/stream-fxpractice/fxtrade.oanda.com |
| `CMC_KEY` | pro-api.coinmarketcap.com |
| `TIINGO_TOKEN` | api.tiingo.com |
| `TWELVEDATA_KEY` | api.twelvedata.com |
| `BITPANDA_KEY` | api.fusion.bitpanda.com |

Set each one with `wrangler secret put NAME`.

## Binance: asked by the browser itself

Binance's market-data mirror (`data-api.binance.vision`) refuses Cloudflare Workers with a 403 and
answers any origin, so the page asks it directly (`relay::answers_browsers`,
`Transport::get_direct`). The relay is only the fallback when the browser gets no answer.

## WebSockets

Browser WebSockets aren't subject to CORS or COEP, so public feeds (Binance, Bybit, OKX…) are
dialled **directly**. A socket goes through `/relay/ws?url=…` only when its URL or its subscribe
messages carry a placeholder (Alpaca's and Tiingo's streams sign in with a message), or its host is
listed in `RelayConfig::relayed_socket_hosts` (a venue that refuses a browser's `Origin`). The
relay fills in placeholders in messages from the page to the venue, and passes everything else
through untouched.

Threads: a WebSocket belongs to the thread that opened it, and that thread has to keep returning
to its event loop. So every socket is opened on the **host thread**, the one `net_web::init` was
called on (the page's). A `WebLink` on any thread talks to the host through two lock-free-waiting
queues: commands in, events out. A timer on the host drains the commands every 10 ms. The blocking
`feed::run*` therefore works from a worker thread, as upstream's feed threads expect.
`web::spawn_feed` runs the same `Feed` from a timer for code with no thread of its own.

A browser answers ping frames itself and can't send one, so `Keepalive::Frame` relies on the
data-silence deadline alone. `Text` and `Beat` keepalives work as they do natively.

## Auth

`web/worker/src/auth.ts` admits a request that carries a Cloudflare Access JWT, verified against
the team's keys and the app's audience (from the `Cf-Access-Jwt-Assertion` header or the
`CF_Authorization` cookie). Failing that, it admits a request carrying `RELAY_TOKEN` (as a bearer
header, `x-relay-token`, `?token=` for a socket, which is checked before the upgrade is accepted, or
`token` in the envelope), compared in constant time. With no Access settings and no token,
nobody gets in. Phase 1 (now) is the free workers.dev URL with the token as the only lock. The
app's files are public there, so the page must get the token from the user, not from its own
bundle. Phase 2 puts a hostname Access app on a custom domain and turns workers.dev off. The relay
only asks hosts on its list (`web/worker/src/hosts.ts`, plus `EXTRA_HOSTS`), and every redirect hop
is checked again, so it isn't an open proxy. Image-only hosts answer only binary requests whose
answer is `image/*`.

## Binance from the US

`api.binance.com` and `stream.binance.com` refuse US addresses with HTTP 451. That covers a US
user's browser and the relay's Cloudflare egress near them. Binance serves the same public spot
market data, with no key and no regional block, from `data-api.binance.vision` and
`data-stream.binance.vision`. So the browser build moves spot candles, quotes, depth, trades and
exchange info, plus the spot WebSocket streams, to those mirrors (`relay::binance_mirror`, applied
in `WebHttp` and `RelayConfig::socket_url`). Anything else, such as account calls, is left as it
was. Binance futures (`fapi`, `fstream`) have no mirror and stay unreachable from the US. US users
pick another venue for perpetuals. Upstream has no Binance.US venue.

## ureq's agents

Code that builds its own `ureq` agent (`service::net::agent`: the AI assistant's model calls,
webhooks, snapshot uploads, link previews, Alpaca sign-in, custom web sources) keeps working on
wasm. There, `agent.rs` gives each agent a connector whose "connection" is the relay
(`service/net/relay_transport.rs`). ureq writes its HTTP/1.1 request as it would to a socket. The
transport reads that request back (`degenview_net_web::h1`), sends it as one envelope (with the
body as `body_base64`, and `binary` for the answer), and hands ureq the answer as HTTP/1.1 bytes,
framed by length, with `Connection: close`. Nothing is looked up locally. The one loss is
streaming: a streamed answer arrives whole. The relay allows these services' hosts
(`SERVICE_HOSTS` in `web/worker/src/hosts.ts`). Webhook targets are the user's own and go in
`EXTRA_HOSTS`. A Worker's raw TCP (`connect()`) was not an option: it can't reach hosts behind
Cloudflare, which most of these are.

## Native only

Proxy settings, DNS over HTTPS, the Russian-root TLS agent, `multipart`, and raw `ws::connect`,
`ws::dial` and `ws::Health` have no browser meaning: on wasm, `service::net` leaves them out. Their
callers need a `cfg` or a relay-based replacement (the list is in the hand-off notes): webhooks,
snapshot upload, LLM calls, link previews, custom web and stream sources, Postgres import, the
updater, the alert runtime's and broker's proxy use, and the network settings screens.

## Running

```sh
cargo test -p degenview-net-web                                   # 40 tests, natively
cargo clippy -p degenview-net-web --target wasm32-unknown-unknown
cd web/worker && npm install && npm test                          # 22 tests
npx wrangler dev                                                  # put RELAY_TOKEN in .dev.vars
```
