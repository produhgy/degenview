// The hosts the relay may ask: the venues DegenView reads market data from. Anything else is
// refused, so the relay is not an open proxy. Taken from the URLs in crates/market and the app's
// feeds (fx, fundamentals); `EXTRA_HOSTS` adds more without a deploy of code.
// A leading dot allows every subdomain (KuCoin hands out socket hosts per connection).
export const VENUE_HOSTS: readonly string[] = [
  "ai.vietcap.com.vn",
  "api-fxpractice.oanda.com",
  "api-fxtrade.oanda.com",
  "stream-fxpractice.oanda.com",
  "stream-fxtrade.oanda.com",
  "api.binance.com",
  "fapi.binance.com",
  "stream.binance.com",
  "fstream.binance.com",
  // Binance's unrestricted market-data mirrors (crates/net-web relay.rs binance_mirror).
  "data-api.binance.vision",
  "data-stream.binance.vision",
  "data.binance.vision",
  "open-api.bingx.com",
  "open-api-swap.bingx.com",
  "open-api-ws.bingx.com",
  "demo.dxfeed.com",
  "api.bitget.com",
  "ws.bitget.com",
  "api.bitvavo.com",
  "ws.bitvavo.com",
  "api.bybit.com",
  "stream.bybit.com",
  "api.coingecko.com",
  "api.coinmarketcap.com",
  "pro-api.coinmarketcap.com",
  "api.derivws.com",
  "api.dexscreener.com",
  "api.exchange.coinbase.com",
  "api.frankfurter.dev",
  "api.fusion.bitpanda.com",
  "api.gateio.ws",
  "api.geckoterminal.com",
  "api.hyperliquid.xyz",
  "api.kraken.com",
  "ws.kraken.com",
  ".kucoin.com",
  "api.mexc.com",
  "wbs-api.mexc.com",
  "api.robinhood.com",
  "nummus.robinhood.com",
  "api.tiingo.com",
  "api.twelvedata.com",
  "biquote.io",
  "clob.polymarket.com",
  "data-api.polymarket.com",
  "gamma-api.polymarket.com",
  "external-api.kalshi.com",
  "data.alpaca.markets",
  "paper-api.alpaca.markets",
  "api.alpaca.markets",
  "stream.data.alpaca.markets",
  "fc.yahoo.com",
  "query1.finance.yahoo.com",
  "query2.finance.yahoo.com",
  "iss.moex.com",
  "trading.vietcap.com.vn",
  "ws.bitstamp.net",
  "www.bitstamp.net",
  "www.nasdaqtrader.com",
  // Company fundamentals (the degenview-fundamentals crate).
  "data.sec.gov",
  "www.sec.gov",
  // Crypto news (service::news).
  "cointelegraph.com",
  "decrypt.co",
  "www.theblock.co",
  "www.okx.com",
  "ws.okx.com",
];

// Services the app talks to beside market data: the AI assistant's model providers, chart
// snapshot hosting, link previews of posts. Webhook targets are the user's own: add them to
// EXTRA_HOSTS.
export const SERVICE_HOSTS: readonly string[] = [
  "api.openai.com",
  "api.anthropic.com",
  "openrouter.ai",
  "api.x.ai",
  "api.mistral.ai",
  "api.groq.com",
  "api.deepseek.com",
  "generativelanguage.googleapis.com",
  "opencode.ai",
  "api.imgbb.com",
  "publish.x.com",
  "cdn.syndication.twimg.com",
];

// Hosts asked only for images (logos, icons, flags, market artwork), with `binary: true`, and only an
// answer whose Content-Type is an image is handed back. The page is cross-origin isolated (COEP), so
// it loads no image from another origin itself.
export const IMAGE_HOSTS: readonly string[] = [
  "raw.githubusercontent.com",
  "financialmodelingprep.com",
  "assets.coingecko.com",
  "coin-images.coingecko.com",
  "s2.coinmarketcap.com",
  "polymarket-upload.s3.us-east-2.amazonaws.com",
  "kalshi-public-docs.s3.amazonaws.com",
  "i.ibb.co",
  "pbs.twimg.com",
  "unavatar.io",
];

function listed(host: string, entries: Iterable<string>): boolean {
  const lower = host.toLowerCase();
  for (const entry of entries) {
    const e = entry.trim().toLowerCase();
    if (!e) continue;
    if (e.startsWith(".") ? lower.endsWith(e) || lower === e.slice(1) : lower === e) return true;
  }
  return false;
}

export function isAllowedHost(host: string, extra = "", image = false): boolean {
  return (
    listed(host, VENUE_HOSTS) ||
    listed(host, SERVICE_HOSTS) ||
    listed(host, extra.split(",")) ||
    (image && listed(host, IMAGE_HOSTS))
  );
}

/** The URL if it is one the relay may ask: https or wss, on an allowed host, default port or 443/9443. */
export function allowedUrl(raw: string, extra = "", schemes = ["https:"], image = false): URL | string {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return "bad_url";
  }
  if (!schemes.includes(url.protocol)) return "bad_scheme";
  if (url.username || url.password) return "bad_url";
  if (url.port && !["443", "9443"].includes(url.port)) return "bad_port";
  if (!isAllowedHost(url.hostname, extra, image)) return "host_not_allowed";
  return url;
}
