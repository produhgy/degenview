// POST /relay/http: one request to a venue, sent as a JSON envelope (web/net/src/relay.rs) in a
// text/plain body, which keeps it a simple cross-origin request with no preflight. The answer is
// the venue's status, every header (Set-Cookie included, which a browser would hide) and body.
import { authenticate } from "../auth";
import type { Env } from "../env";
import { allowedUrl, isAllowedHost } from "../hosts";
import { fill, SecretError } from "../secrets";

export interface Envelope {
  method: string;
  url: string;
  headers?: [string, string][];
  body?: string | null;
  /** A body that is not text (an image upload), as base64, in place of `body`. */
  body_base64?: string | null;
  max_body_bytes?: number;
  token?: string | null;
  /** Answer with `body_base64` instead of `body`: an image. */
  binary?: boolean;
}

const TIMEOUT_MS = 12_000;
const MAX_REDIRECTS = 5;
const MOST_BODY_BYTES = 32 * 1024 * 1024;
/** Headers a client may not choose: fetch owns them, or they would let the request pass for another. */
const DROPPED = new Set([
  "host",
  "connection",
  "content-length",
  "transfer-encoding",
  "upgrade",
  "cf-connecting-ip",
  "x-forwarded-for",
  "x-real-ip",
]);

export function refuse(status: number, error: string, extra: Record<string, unknown> = {}): Response {
  return Response.json({ error, ...extra }, { status });
}

function parseEnvelope(text: string): Envelope | null {
  try {
    const value = JSON.parse(text) as Envelope;
    if (typeof value?.method !== "string" || typeof value?.url !== "string") return null;
    return value;
  } catch {
    return null;
  }
}

/** The body's bytes, or null once it passes `limit` bytes (reading stops there). */
export async function readLimited(response: Response, limit: number): Promise<Uint8Array | null> {
  if (!response.body) return new Uint8Array();
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const all = new Uint8Array(total);
  let at = 0;
  for (const chunk of chunks) {
    all.set(chunk, at);
    at += chunk.byteLength;
  }
  return all;
}

function base64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

function answerHeaders(response: Response): [string, string][] {
  const out: [string, string][] = [];
  response.headers.forEach((value, key) => {
    if (key.toLowerCase() !== "set-cookie") out.push([key.toLowerCase(), value]);
  });
  const withCookies = response.headers as Headers & { getSetCookie?: () => string[] };
  const cookies = typeof withCookies.getSetCookie === "function" ? withCookies.getSetCookie() : [];
  for (const cookie of cookies) out.push(["set-cookie", cookie]);
  return out;
}

export async function relayHttp(
  request: Request,
  env: Env,
  upstream: typeof fetch = fetch,
): Promise<Response> {
  if (request.method !== "POST") return refuse(405, "method_not_allowed");
  const envelope = parseEnvelope(await request.text());
  if (!envelope) return refuse(400, "bad_envelope");
  const identity = await authenticate(request, env, envelope.token);
  if (identity instanceof Response) return identity;

  let method = envelope.method.toUpperCase();
  if (!["GET", "POST", "HEAD", "PUT", "PATCH", "DELETE"].includes(method)) return refuse(400, "method_not_allowed");
  const limit = Math.min(Math.max(1, envelope.max_body_bytes ?? 8 * 1024 * 1024), MOST_BODY_BYTES);

  const binary = envelope.binary === true;
  let target = allowedUrl(envelope.url, env.EXTRA_HOSTS, ["https:"], binary);
  if (typeof target === "string") return refuse(403, target, { detail: hostOf(envelope.url) });
  let body: string | undefined = envelope.body ?? undefined;
  let bytesBody: Uint8Array | undefined;
  if (typeof envelope.body_base64 === "string") {
    try {
      bytesBody = Uint8Array.from(atob(envelope.body_base64), (c) => c.charCodeAt(0));
    } catch {
      return refuse(400, "bad_envelope", { detail: "body_base64" });
    }
  }

  for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
    const host = target.hostname;
    let url: string;
    const headers = new Headers();
    try {
      url = fill(target.toString(), host, env);
      for (const [name, value] of envelope.headers ?? []) {
        if (!DROPPED.has(name.toLowerCase())) headers.append(name, fill(value, host, env));
      }
      if (body !== undefined) body = fill(body, host, env);
    } catch (error) {
      if (error instanceof SecretError) return refuse(403, error.code, { detail: error.secret });
      throw error;
    }
    if (!headers.has("user-agent")) headers.set("User-Agent", "DegenView-Web");

    let response: Response;
    try {
      response = await upstream(url, {
        method,
        headers,
        body: ["POST", "PUT", "PATCH", "DELETE"].includes(method) ? (bytesBody ?? body) : undefined,
        redirect: "manual",
        signal: AbortSignal.timeout(TIMEOUT_MS),
      });
    } catch (error) {
      const name = (error as Error)?.name;
      return refuse(502, name === "TimeoutError" || name === "AbortError" ? "timeout" : "unreachable", {
        detail: String((error as Error)?.message ?? error),
      });
    }

    const location = response.headers.get("Location");
    if ([301, 302, 303, 307, 308].includes(response.status) && location) {
      // Every hop is checked as the first was: a redirect must not lead the relay off the list.
      const next = allowedUrl(new URL(location, target).toString(), env.EXTRA_HOSTS, ["https:"], binary);
      if (typeof next === "string") return refuse(403, next, { detail: hostOf(location) });
      if (response.status === 303 || ((response.status === 301 || response.status === 302) && method === "POST")) {
        method = "GET";
        body = undefined;
        bytesBody = undefined;
      }
      // Keys stay with the host they were meant for.
      if (next.hostname !== target.hostname) envelope.headers = [];
      target = next;
      continue;
    }

    // An image-only host hands back images and nothing else.
    const finalHost = target.hostname;
    const venueHost = isAllowedHost(finalHost, env.EXTRA_HOSTS);
    if (!venueHost && !(response.headers.get("Content-Type") ?? "").startsWith("image/")) {
      return refuse(403, "not_an_image", { detail: finalHost });
    }
    const bytes = method === "HEAD" ? new Uint8Array() : await readLimited(response, limit);
    if (bytes === null) return refuse(502, "too_large", { limit });
    const answered = answerHeaders(response);
    return Response.json(
      binary
        ? { status: response.status, headers: answered, body_base64: base64(bytes) }
        : { status: response.status, headers: answered, body: new TextDecoder().decode(bytes) },
    );
  }
  return refuse(502, "too_many_redirects");
}

function hostOf(raw: string): string {
  try {
    return new URL(raw).hostname;
  } catch {
    return "";
  }
}
