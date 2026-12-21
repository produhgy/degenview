// /sync/v1/*: the D1 sync API, owned by the storage work ("Move DegenView storage to Cloudflare
// D1"). The router authenticates before calling this. A placeholder until that lands.
import type { Identity } from "../auth";
import type { Env } from "../env";

export async function handleSync(_request: Request, _env: Env, _identity: Identity): Promise<Response> {
  return Response.json({ error: "not_implemented" }, { status: 501 });
}
