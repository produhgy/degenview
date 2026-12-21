import { describe, expect, it } from "vitest";
import { authenticate, sameSecret } from "../src/auth";
import type { Env } from "../src/env";
import { allowedUrl, isAllowedHost } from "../src/hosts";
import worker, { route } from "../src/index";
import { fill, heldSecrets, SecretError } from "../src/secrets";

const env: Env = { RELAY_TOKEN: "tok", TIINGO_TOKEN: "real-tiingo", ALPACA_KEY_ID: "AK", ALPACA_SECRET: "SK" };

type Call = { url: string; init: RequestInit };

function upstream(answers: Response[]): { fetch: typeof fetch; calls: Call[] } {
  const calls: Call[] = [];
  return {
    calls,
    fetch: (async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      const answer = answers.shift();
      if (!answer) throw new Error("no more answers");
      return answer;
    }) as unknown as typeof fetch,
  };
}

function envelope(body: Record<string, unknown>, headers: Record<string, string> = {}): Request {
  return new Request("https://charts.example.com/relay/http", {
    method: "POST",
    headers: { "Content-Type": "text/plain;charset=UTF-8", ...headers },
    body: JSON.stringify({ token: "tok", ...body }),
  });
}

describe("hosts", () => {
  it("allows the venues, their listed subdomains and extras, and nothing else", () => {
    expect(isAllowedHost("api.binance.com")).toBe(true);
    expect(isAllowedHost("ws-api-spot.kucoin.com")).toBe(true);
    expect(isAllowedHost("evil.com")).toBe(false);
    expect(isAllowedHost("api.binance.com.evil.com")).toBe(false);
    expect(isAllowedHost("calendar.example", "calendar.example, other")).toBe(true);
  });

  it("refuses other schemes, ports and credentials in the URL", () => {
    expect(allowedUrl("http://api.binance.com/")).toBe("bad_scheme");
    expect(allowedUrl("https://api.binance.com:8080/")).toBe("bad_port");
    expect(allowedUrl("https://u:p@api.binance.com/")).toBe("bad_url");
    expect(allowedUrl("wss://stream.binance.com:9443/ws", "", ["wss:"])).toBeInstanceOf(URL);
  });
});

describe("secrets", () => {
  it("fills a placeholder for its bound host, raw or percent-encoded", () => {
    expect(fill("Token {{secret:TIINGO_TOKEN}}", "api.tiingo.com", env)).toBe("Token real-tiingo");
    expect(fill("?k=%7B%7Bsecret:TIINGO_TOKEN%7D%7D", "api.tiingo.com", env)).toBe("?k=real-tiingo");
  });

  it("refuses a placeholder sent to any other host, and one it does not hold", () => {
    expect(() => fill("{{secret:TIINGO_TOKEN}}", "api.binance.com", env)).toThrow(SecretError);
    expect(() => fill("{{secret:CMC_KEY}}", "pro-api.coinmarketcap.com", env)).toThrow(/secret_missing/);
  });

  it("lists held secrets by name", () => {
    expect(heldSecrets(env).sort()).toEqual(["ALPACA_KEY_ID", "ALPACA_SECRET", "TIINGO_TOKEN"]);
  });
});

describe("auth", () => {
  it("accepts the token in any of its places and refuses a wrong one", async () => {
    const ok = (headers: Record<string, string>, url = "https://w/relay/config") =>
      authenticate(new Request(url, { headers }), env);
    expect(await ok({ Authorization: "Bearer tok" })).toEqual({ email: null, via: "token" });
    expect(await ok({ "x-relay-token": "tok" })).toEqual({ email: null, via: "token" });
    expect(await ok({}, "https://w/relay/ws?token=tok")).toEqual({ email: null, via: "token" });
    expect(await ok({ "x-relay-token": "nope" })).toBeInstanceOf(Response);
    expect(await authenticate(new Request("https://w/"), {})).toBeInstanceOf(Response);
    expect(sameSecret("abc", "abd")).toBe(false);
  });

  it("takes a verified Access JWT, from the header or the cookie, and its email", async () => {
    const access: Env = { ACCESS_TEAM_DOMAIN: "https://team.cloudflareaccess.com", ACCESS_AUD: "aud" };
    const verify = async (jwt: string) => {
      if (jwt !== "good") throw new Error("bad signature");
      return { email: "me@example.com" };
    };
    const header = new Request("https://w/", { headers: { "Cf-Access-Jwt-Assertion": "good" } });
    expect(await authenticate(header, access, null, verify)).toEqual({ email: "me@example.com", via: "access" });
    const cookie = new Request("https://w/", { headers: { Cookie: "a=1; CF_Authorization=good" } });
    expect(await authenticate(cookie, access, null, verify)).toEqual({ email: "me@example.com", via: "access" });
    const forged = new Request("https://w/", { headers: { "Cf-Access-Jwt-Assertion": "forged" } });
    expect(await authenticate(forged, access, null, verify)).toBeInstanceOf(Response);
  });
});

describe("POST /relay/http", () => {
  it("asks the venue and hands back status, headers, every cookie and body", async () => {
    const headers = new Headers({ "X-MBX-USED-WEIGHT-1M": "12" });
    headers.append("Set-Cookie", "A3=d; Path=/");
    headers.append("Set-Cookie", "B=2");
    const venue = upstream([new Response("nope", { status: 404, headers })]);
    const response = await route(
      envelope({ method: "GET", url: "https://fc.yahoo.com/", headers: [["Cookie", "x=1"]] }),
      env,
      venue.fetch,
    );
    expect(response.status).toBe(200);
    const reply = (await response.json()) as { status: number; headers: [string, string][]; body: string };
    expect(reply.status).toBe(404);
    expect(reply.body).toBe("nope");
    expect(reply.headers.filter(([k]) => k === "set-cookie").map(([, v]) => v)).toEqual(["A3=d; Path=/", "B=2"]);
    expect(reply.headers).toContainEqual(["x-mbx-used-weight-1m", "12"]);
    const sent = new Headers(venue.calls[0]!.init.headers);
    expect(sent.get("cookie")).toBe("x=1");
    expect(sent.get("user-agent")).toBe("DegenView-Web");
  });

  it("writes the key in on the way out", async () => {
    const venue = upstream([new Response("[]")]);
    await route(
      envelope({
        method: "GET",
        url: "https://api.tiingo.com/tiingo/daily/aapl/prices",
        headers: [["Authorization", "Token {{secret:TIINGO_TOKEN}}"]],
      }),
      env,
      venue.fetch,
    );
    expect(new Headers(venue.calls[0]!.init.headers).get("authorization")).toBe("Token real-tiingo");
  });

  it("refuses a host off the list, a key aimed at the wrong host, and a caller without the token", async () => {
    const venue = upstream([]);
    const offList = await route(envelope({ method: "GET", url: "https://evil.com/" }), env, venue.fetch);
    expect(offList.status).toBe(403);
    expect(await offList.json()).toEqual({ error: "host_not_allowed", detail: "evil.com" });
    const misaimed = await route(
      envelope({ method: "GET", url: "https://api.binance.com/?k={{secret:TIINGO_TOKEN}}" }),
      env,
      venue.fetch,
    );
    expect(((await misaimed.json()) as { error: string }).error).toBe("secret_not_allowed");
    const anonymous = await route(envelope({ method: "GET", url: "https://api.binance.com/", token: null }), env, venue.fetch);
    expect(anonymous.status).toBe(401);
    expect(venue.calls).toHaveLength(0);
  });

  it("follows a redirect on the list and refuses one off it", async () => {
    const venue = upstream([
      new Response(null, { status: 302, headers: { Location: "https://query2.finance.yahoo.com/v8" } }),
      new Response("ok"),
    ]);
    const followed = await route(envelope({ method: "GET", url: "https://query1.finance.yahoo.com/v8" }), env, venue.fetch);
    expect(((await followed.json()) as { body: string }).body).toBe("ok");
    expect(venue.calls[1]!.url).toBe("https://query2.finance.yahoo.com/v8");

    const away = upstream([new Response(null, { status: 302, headers: { Location: "https://evil.com/" } })]);
    const refused = await route(envelope({ method: "GET", url: "https://query1.finance.yahoo.com/v8" }), env, away.fetch);
    expect(refused.status).toBe(403);
  });

  it("stops reading a body past the limit", async () => {
    const venue = upstream([new Response("0123456789")]);
    const response = await route(
      envelope({ method: "GET", url: "https://api.binance.com/", max_body_bytes: 4 }),
      env,
      venue.fetch,
    );
    expect(await response.json()).toEqual({ error: "too_large", limit: 4 });
  });

  it("brings an image back as base64, from an image host only when asked as binary", async () => {
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const venue = upstream([new Response(png, { headers: { "Content-Type": "image/png" } })]);
    const url = "https://raw.githubusercontent.com/spothq/cryptocurrency-icons/master/128/color/btc.png";
    const reply = await route(envelope({ method: "GET", url, binary: true }), env, venue.fetch);
    expect(((await reply.json()) as { body_base64: string }).body_base64).toBe("iVBORw==");

    const asText = await route(envelope({ method: "GET", url }), env, upstream([]).fetch);
    expect(asText.status).toBe(403);

    const notImage = upstream([new Response("<html>", { headers: { "Content-Type": "text/html" } })]);
    const refused = await route(envelope({ method: "GET", url, binary: true }), env, notImage.fetch);
    expect(((await refused.json()) as { error: string }).error).toBe("not_an_image");
  });

  it("sends a byte body given as base64, and allows a PUT", async () => {
    const venue = upstream([new Response("{}", { headers: { "Content-Type": "application/json" } })]);
    await route(
      envelope({ method: "PUT", url: "https://api.imgbb.com/1/upload", body_base64: "/9g=", binary: true }),
      env,
      venue.fetch,
    );
    expect(venue.calls[0]!.init.method).toBe("PUT");
    expect(Array.from(venue.calls[0]!.init.body as Uint8Array)).toEqual([0xff, 0xd8]);
  });

  it("POSTs a JSON body", async () => {
    const venue = upstream([new Response("{}")]);
    await route(
      envelope({
        method: "POST",
        url: "https://api.hyperliquid.xyz/info",
        headers: [["Content-Type", "application/json"]],
        body: '{"type":"meta"}',
      }),
      env,
      venue.fetch,
    );
    expect(venue.calls[0]!.init.method).toBe("POST");
    expect(venue.calls[0]!.init.body).toBe('{"type":"meta"}');
  });
});

describe("other routes", () => {
  it("names the keys it holds without their values", async () => {
    const response = await route(
      new Request("https://w/relay/config", { headers: { "x-relay-token": "tok" } }),
      { ...env, OANDA_ACCOUNT: "001-1", OANDA_PRACTICE: "true" },
    );
    const body = await response.json();
    expect(body).toEqual({
      secrets: ["ALPACA_KEY_ID", "ALPACA_SECRET", "TIINGO_TOKEN"],
      oanda_account: "001-1",
      oanda_practice: true,
    });
    expect(JSON.stringify(body)).not.toContain("real-tiingo");
  });

  it("refuses a socket request that is not an upgrade, or aimed off the list", async () => {
    expect((await route(new Request("https://w/relay/ws?url=wss://ws.okx.com&token=tok"), env)).status).toBe(426);
    const offList = new Request("https://w/relay/ws?url=wss://evil.com&token=tok", { headers: { Upgrade: "websocket" } });
    expect((await route(offList, env)).status).toBe(403);
  });

  it("authenticates before the sync API", async () => {
    expect((await route(new Request("https://w/sync/v1/fetch"), env)).status).toBe(401);
    // Past the sign-in, the sync routes answer: no D1 database is bound in this test.
    const ok = new Request("https://w/sync/v1/fetch", { method: "POST", headers: { Authorization: "Bearer tok" } });
    expect((await route(ok, env)).status).toBe(503);
  });
});

describe("the Worker's own responses", () => {
  it("carry the isolation headers, refusals included", async () => {
    const response = await worker.fetch(new Request("https://w/relay/config"), env);
    expect(response.status).toBe(401);
    expect(response.headers.get("Cross-Origin-Embedder-Policy")).toBe("require-corp");
    expect(response.headers.get("Cross-Origin-Opener-Policy")).toBe("same-origin");
  });

  it("serve a path no static asset matched from R2, or a 404", async () => {
    const missing = await worker.fetch(new Request("https://w/pkg/app.wasm"), env);
    expect(missing.status).toBe(404);
    expect(missing.headers.get("Cross-Origin-Embedder-Policy")).toBe("require-corp");
    const bucket = {
      get: async (key: string) =>
        key === "pkg/app.wasm"
          ? { body: new Response("wasm").body, size: 4, httpEtag: '"e"', writeHttpMetadata: () => {} }
          : null,
    } as unknown as R2Bucket;
    const found = await worker.fetch(new Request("https://w/pkg/app.wasm"), { ...env, LARGE_ASSETS: bucket });
    expect(found.headers.get("Content-Type")).toBe("application/wasm");
    expect(await found.text()).toBe("wasm");
  });

  it("let nobody in when neither Access nor a token is configured", async () => {
    const open = await worker.fetch(new Request("https://w/relay/config", { headers: { "x-relay-token": "" } }), {});
    expect(open.status).toBe(401);
    const forgedAccess = new Request("https://w/sync/v1/x", { headers: { "Cf-Access-Jwt-Assertion": "anything" } });
    expect((await worker.fetch(forgedAccess, { RELAY_TOKEN: "tok" })).status).toBe(401);
  });

  it("check a socket's token before accepting the upgrade", async () => {
    const socket = new Request("https://w/relay/ws?url=wss://ws.okx.com/ws", { headers: { Upgrade: "websocket" } });
    expect((await worker.fetch(socket, env)).status).toBe(401);
  });
});
