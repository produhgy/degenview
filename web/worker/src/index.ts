// The DegenView web Worker's router. Static files come from the asset store (wrangler.toml);
// these routes run Worker code:
//   POST /relay/http   a venue request in an envelope (relay/http.ts)
//   GET  /relay/ws     a venue WebSocket through the Worker (relay/ws.ts)
//   GET  /relay/config which venue keys the Worker holds, by name (never their values)
//   *    /sync/v1/*    the D1 sync API (sync/index.ts), authenticated here first
import { authenticate } from "./auth";
import { corsHeaders, withCors } from "./cors";
import type { Env } from "./env";
import { relayHttp, refuse } from "./relay/http";
import { relayWs } from "./relay/ws";
import { heldSecrets } from "./secrets";
import { serveLargeAsset } from "./large-assets";
import { handleSync } from "./sync";

export type { Env } from "./env";

export async function route(request: Request, env: Env, upstream: typeof fetch = fetch): Promise<Response> {
  const { pathname } = new URL(request.url);
  if (request.method === "OPTIONS") return new Response(null, { status: 204, headers: corsHeaders(request, env) });

  if (pathname === "/relay/http") return relayHttp(request, env, upstream);
  if (pathname === "/relay/ws") return relayWs(request, env, upstream);
  if (pathname === "/relay/config") {
    const identity = await authenticate(request, env);
    if (identity instanceof Response) return identity;
    return Response.json({
      secrets: heldSecrets(env),
      oanda_account: env.OANDA_ACCOUNT || null,
      oanda_practice: env.OANDA_PRACTICE === "true",
    });
  }
  if (pathname === "/sync/v1" || pathname.startsWith("/sync/v1/")) {
    const identity = await authenticate(request, env);
    if (identity instanceof Response) return identity;
    return handleSync(request, env, identity);
  }
  return refuse(404, "not_found");
}

// Every response the Worker builds carries the cross-origin isolation headers: the site's
// _headers file covers only static assets. A WebSocket upgrade (101) is passed on untouched.
const ISOLATION: Record<string, string> = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
};

export function isolate(response: Response): Response {
  if (response.status === 101 || response.webSocket) return response;
  const out = new Response(response.body, response);
  for (const [key, value] of Object.entries(ISOLATION)) out.headers.set(key, value);
  return out;
}

const API_PREFIXES = ["/relay/", "/sync/", "/api/"];

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const { pathname } = new URL(request.url);
    if (API_PREFIXES.some((prefix) => pathname.startsWith(prefix))) {
      return isolate(withCors(await route(request, env), request, env));
    }
    // Worker code sees any other path only when no static asset matched it: a .wasm too big for
    // the asset store (kept in R2), or nothing.
    return (await serveLargeAsset(request, env)) ?? isolate(new Response("Not found", { status: 404 }));
  },
} satisfies ExportedHandler<Env>;
