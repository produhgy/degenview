// Two changes for web/worker/src/index.ts (owned by the networking thread).

// 1. Every response the Worker builds itself must carry the isolation
//    headers, because _headers only applies to static asset responses.
//    WebSocket upgrades (101) are returned untouched.
const ISOLATION: Record<string, string> = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
};
export function isolate(res: Response): Response {
  if (res.status === 101 || (res as any).webSocket) return res;
  const out = new Response(res.body, res);
  for (const [k, v] of Object.entries(ISOLATION)) out.headers.set(k, v);
  return out;
}

// 2. Non-API requests only reach Worker code when no static asset matched
//    (not_found_handling = "none"). Try the R2 fallback for big files, then 404.
//
//    export default {
//      async fetch(request, env, ctx) {
//        const url = new URL(request.url);
//        if (url.pathname.startsWith("/relay/") || url.pathname.startsWith("/sync/") || url.pathname.startsWith("/api/")) {
//          return isolate(await route(request, env, ctx));   // existing router + authenticate()
//        }
//        // No static asset matched: a file over 25 MiB may live in R2.
//        return (await serveLargeAsset(request, env)) ?? isolate(new Response("Not found", { status: 404 }));
//      },
//    };
//
//    import { serveLargeAsset, type LargeAssetsEnv } from "./large-assets";
//    Env gains:  ASSETS: Fetcher;  and extends LargeAssetsEnv (LARGE_ASSETS?: R2Bucket)
