# DegenView web: hosting on Cloudflare (v0, 2026-12-21)

In the fork, branch `web/hosting` already holds `web/_headers`, `web/worker/src/large-assets.ts`,
`.github/workflows/deploy-web.yml` and `deploy/`. The wrangler.toml lines and router changes are
for the networking thread to merge into `web/worker` (see the table below).

Owner: the hosting thread ("Host DegenView web on Cloudflare"). Nothing has been created in
Ryan's Cloudflare account yet. Everything here was tested locally with wrangler 4.176.0
(`wrangler dev`): the isolation headers on the page, the .wasm and Worker routes,
`crossOriginIsolated === true` in headless Chrome, and a WebSocket through the Worker.

## Shape: one Worker, not Pages + separate Workers

The networking and storage threads already agreed on one Worker (`web/worker/`) with
`/relay/http`, `/relay/ws` and `/sync/v1/*`. So the simplest host is that same Worker with
Workers Static Assets: it serves the built app too. Page, relay and sync are one origin by
construction, there are no service bindings or proxies, and one `wrangler deploy` ships both.
Cloudflare now steers new projects to Workers Static Assets over Pages; `_headers` works the same.

- Static files (index.html, JS glue, .wasm, worker scripts) come from the asset store with the
  `_headers` rules. Asset requests are free and do not invoke Worker code.
- `run_worker_first = ["/relay/*", "/sync/*", "/api/*"]` sends only API paths to Worker code.
- `_headers` does NOT apply to responses the Worker builds, so the router must add
  COOP/COEP/CORP itself (`worker/router-snippet.ts`). WebSocket 101 responses are left alone
  (COEP does not govern WebSockets).
- Open point for shell + storage: the contract says the D1 endpoint goes under `/api/*`, the
  storage thread built `/sync/v1/*`. Both prefixes are routed, so either works; pick one.

## Files here and where they go in the fork

| File here | Goes to | Owner who merges it |
| --- | --- | --- |
| `web/_headers` | `web/` source copied into the build output (`web/dist/_headers`) | shell |
| `worker/wrangler.assets.toml` | merged into `web/worker/wrangler.toml` | networking |
| `worker/router-snippet.ts` | `web/worker/src/index.ts` (isolate() + R2/404 fallback) | networking |
| `web/worker/src/large-assets.ts` | (in this branch) (R2 fallback for files over 25 MiB) | networking (written by hosting) |
| `.github/workflows/deploy-web.yml` | same path | shell (CI) |
| `deploy/check-headers.sh` | same path | hosting |

Assumption to confirm with the shell: the build leaves the site in `web/dist` via
`scripts/build-web.sh --release`. Change `[assets].directory` and the workflow if not.

## Sign-in, phase 1 (Ryan chose this 2026-12-21): workers.dev + token

- URL `https://degenview-web.<account-subdomain>.workers.dev`, `workers_dev = true`,
  `preview_urls = false`. No Cloudflare Access, no domain, no Zero Trust signup, no card.
- The static app is public (GPL code, no data in it). `/relay/*` and `/sync/*` require the
  `RELAY_TOKEN` bearer secret (`auth.ts` already supports it). With no ACCESS_* vars set,
  auth.ts must accept only the token and never treat a missing Access config as "allowed".
- The app asks for the token once and keeps it in IndexedDB. Browsers cannot put headers on
  WebSockets, so `/relay/ws` needs the token another way (query string or first message).
- Anyone who gets the token can use the relay and the D1 data, so make it long and random and
  rotate it with `wrangler secret put RELAY_TOKEN` if it leaks.
- Moving to phase 2 later: add the domain route, set `workers_dev = false`, create the Access
  app below, set ACCESS_* vars. No app code changes.

## Sign-in, phase 2 (later): Cloudflare Access on a domain

- Zero Trust Free covers up to 50 users at no charge, but Cloudflare asks for a payment method
  during Zero Trust onboarding even on Free.
- The one-click per-Worker Access (Workers & Pages > Worker > Access) returns 403 on WebSocket
  upgrades, and `/relay/ws` is a WebSocket. So use a self-hosted Access application on a
  hostname instead, which supports WebSockets. That needs the app on a domain in Ryan's
  Cloudflare account (e.g. `charts.<his-domain>`), not the free `*.workers.dev` URL.
- Policy: Allow, Include, Emails = Ryan's address. Session 30 days or so. One-time PIN login
  needs no identity provider setup.
- The Worker still checks the Access JWT (`authenticate()` in `web/worker/src/auth.ts`, against
  `ACCESS_TEAM_DOMAIN` and `ACCESS_AUD`), so a mistake in the Access app cannot expose the relay.
- `workers_dev = false` and `preview_urls = false` so there is no second, unprotected hostname.
- For the CI smoke test, create an Access service token and add a Service Auth policy for it.


## Limits that matter (Workers Free)

- 25 MiB per static file, uncompressed. A release build of the whole app may exceed this.
  Fallback, built and tested: the deploy workflow uploads any file over 25 MiB to an R2 bucket
  under the same path and removes it from web/dist; when no static asset matches, the Worker
  serves it from R2 (`large-assets.ts`) with COOP/COEP/CORP, `application/wasm`, ETag/304, and
  year-long caching for hashed names. Same URL, so the JS glue needs no change. Tested locally
  with a 30 MiB wasm: module workers instantiate it with shared memory, page and workers report
  crossOriginIsolated, also on reload with 304 cache hits. Needs the `LARGE_ASSETS` R2 binding
  and the `LARGE_ASSETS_BUCKET` repository variable; without them the deploy fails on a big file.
  R2 free tier: 10 GB storage, 10M reads a month; enabling R2 asks for a payment method.
  Use hashed file names for the .wasm so old and new deploys never mix.
- 100,000 Worker requests a day and 10 ms CPU per request. Assets do not count. Relay polling and
  sync for one user fit easily; long-lived WebSockets count once per connection.
- 50 subrequests per invocation on Free: the relay makes one per call, fine.

## Deploys

GitHub Actions on push to `web/main` of the fork (`deploy-web.yml`): build wasm, apply D1
migrations, `wrangler deploy`, smoke test. Repository secrets: `CLOUDFLARE_API_TOKEN` (custom
token: Workers Scripts Edit, Workers Routes Edit, D1 Edit, Workers R2 Storage Edit, Account Settings Read; zone DNS Edit
only if wrangler must create the custom domain record), `CLOUDFLARE_ACCOUNT_ID`, and for the
smoke test `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET` plus the `APP_URL` variable.

## Steps in Ryan's account for phase 1, once the connector and fork are ready

1. `wrangler d1 create degenview` (free tier) and put its id in wrangler.toml (storage thread).
2. Only if the .wasm is over 25 MiB: enable R2, `wrangler r2 bucket create degenview-web-large`.
3. `wrangler secret put RELAY_TOKEN` (long random value), plus any venue API keys the relay injects.
4. API token and account id as GitHub secrets on the fork; set `APP_URL` to the workers.dev URL;
   push to `web/main`. The smoke test needs no Access service token in phase 1.
