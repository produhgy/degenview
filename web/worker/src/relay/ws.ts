// GET /relay/ws?url=wss://…: a venue's WebSocket through the Worker, for a socket whose address or
// messages carry a key (`{{secret:NAME}}`, filled in here on the way out) or a venue that refuses a
// browser's Origin. Public feeds are dialled by the page directly and never come here.
import { authenticate } from "../auth";
import type { Env } from "../env";
import { allowedUrl } from "../hosts";
import { fill, SecretError } from "../secrets";
import { refuse } from "./http";

export async function relayWs(request: Request, env: Env, upstream: typeof fetch = fetch): Promise<Response> {
  if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") return refuse(426, "expected_websocket");
  const identity = await authenticate(request, env);
  if (identity instanceof Response) return identity;

  const raw = new URL(request.url).searchParams.get("url") ?? "";
  const target = allowedUrl(raw, env.EXTRA_HOSTS, ["wss:"]);
  if (typeof target === "string") return refuse(403, target);
  const host = target.hostname;

  let address: string;
  try {
    // A Worker dials a WebSocket as an https fetch with an Upgrade header.
    address = fill(target.toString(), host, env).replace(/^wss:/, "https:");
  } catch (error) {
    if (error instanceof SecretError) return refuse(403, error.code, { detail: error.secret });
    throw error;
  }

  const answer = await upstream(address, { headers: { Upgrade: "websocket", "User-Agent": "DegenView-Web" } });
  const venue = answer.webSocket;
  if (!venue) return refuse(502, "venue_refused_websocket", { status: answer.status });
  venue.accept();

  const pair = new WebSocketPair();
  const [client, server] = Object.values(pair) as [WebSocket, WebSocket];
  server.accept();

  server.addEventListener("message", (event) => {
    try {
      venue.send(typeof event.data === "string" ? fill(event.data, host, env) : event.data);
    } catch {
      server.close(1008, "secret refused");
      venue.close(1000, "client error");
    }
  });
  venue.addEventListener("message", (event) => {
    try {
      server.send(event.data);
    } catch {
      venue.close(1011, "client gone");
    }
  });
  const closeBoth = (code: number, reason: string) => {
    const safe = code === 1005 || code === 1006 || code < 1000 ? 1000 : code;
    try {
      server.close(safe, reason);
    } catch {}
    try {
      venue.close(safe, reason);
    } catch {}
  };
  server.addEventListener("close", (event) => closeBoth(event.code, event.reason));
  venue.addEventListener("close", (event) => closeBoth(event.code, event.reason));
  server.addEventListener("error", () => closeBoth(1011, "client error"));
  venue.addEventListener("error", () => closeBoth(1011, "venue error"));

  return new Response(null, { status: 101, webSocket: client });
}
