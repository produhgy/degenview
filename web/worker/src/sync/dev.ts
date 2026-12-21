// A stand-alone entry for developing and testing the sync routes without the rest of the Worker
// (wrangler.sync-dev.toml). The real entry is src/index.ts, which authenticates first. Here the
// caller names itself in `x-dev-user`, so tests can play several accounts.
import { handleSync, type SyncEnv } from "./index";

export default {
  async fetch(request: Request, env: SyncEnv): Promise<Response> {
    const url = new URL(request.url);
    if (!url.pathname.includes("/sync/v1/")) return new Response("not found", { status: 404 });
    const account = request.headers.get("x-dev-user") ?? "owner";
    return handleSync(request, env, { email: null, via: "token" }, account);
  },
};
