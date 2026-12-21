// Serves static files too big for Workers Static Assets (25 MiB per file)
// from an R2 bucket, at the same URL the build would have used.
//
// How it is reached: with `not_found_handling = "none"`, a request whose path
// matches no static asset falls through to the Worker. The router calls
// serveLargeAsset() for those requests before returning 404. The build leaves
// the big file out of web/dist and uploads it to R2 under the same path
// (key = path without the leading slash, e.g. "pkg/degenview_bg.wasm").
//
// Headers match the static assets: COOP/COEP/CORP (wasm threads), the right
// Content-Type, ETag revalidation, and long caching for hashed file names.

export interface LargeAssetsEnv {
  LARGE_ASSETS?: R2Bucket;
}

const ISOLATION: Record<string, string> = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
  "X-Content-Type-Options": "nosniff",
};

const TYPES: Record<string, string> = {
  wasm: "application/wasm",
  js: "text/javascript; charset=utf-8",
  json: "application/json",
  dat: "application/octet-stream",
  bin: "application/octet-stream",
};

// A file name with a content hash (e.g. degenview_bg-3f9a1c2e.wasm) never
// changes, so browsers may keep it for a year without asking again.
const HASHED = /[-.][0-9a-f]{8,}\.[a-z0-9]+$/i;

export async function serveLargeAsset(
  request: Request,
  env: LargeAssetsEnv,
): Promise<Response | null> {
  if (!env.LARGE_ASSETS) return null;
  if (request.method !== "GET" && request.method !== "HEAD") return null;

  const path = new URL(request.url).pathname;
  const key = decodeURIComponent(path.replace(/^\/+/, ""));
  if (!key || key.includes("..")) return null;

  const object = await env.LARGE_ASSETS.get(key, { onlyIf: request.headers });
  if (object === null) return null;

  const headers = new Headers(ISOLATION);
  object.writeHttpMetadata(headers); // contentType / contentEncoding set at upload win
  headers.set("ETag", object.httpEtag);
  if (!headers.has("Content-Type")) {
    const ext = key.split(".").pop()?.toLowerCase() ?? "";
    headers.set("Content-Type", TYPES[ext] ?? "application/octet-stream");
  }
  headers.set(
    "Cache-Control",
    HASHED.test(key) ? "public, max-age=31536000, immutable" : "public, max-age=0, must-revalidate",
  );

  // onlyIf matched the client's If-None-Match: the object has no body.
  if (!("body" in object) || !object.body) {
    return new Response(null, { status: 304, headers });
  }
  headers.set("Content-Length", String(object.size));
  return new Response(request.method === "HEAD" ? null : object.body, { headers });
}
