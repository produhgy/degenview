# Keeping the web version in step with the desktop app

The desktop app is `degenview/degenview`. The web version is `web/main` here. It is the desktop source
plus a browser layer, so staying current means merging each desktop release into it. The desktop moves
fast (about 1,100 commits between rc.57 and rc.64), so merge often: a small merge is an easy one.

A push to `web/main` publishes the live app. Merge through a pull request, never directly.

## Steps

1. Branch from `web/main` and run `tools/web-sync/start.sh`. It merges the newest release, settles
   the catalogs and `Cargo.lock`, and lists what is left. Exit code 10 means nothing is new.
2. Settle the conflicts it lists. Keep both sides' intent: the desktop's change, in the web's shape.
3. Port what the compiler does not ask for. These have a browser version of their own:

   | Desktop | Browser |
   | --- | --- |
   | `crates/market/src/ports` | `crates/net-web` |
   | `venue/socket.rs` (`Session`, `Keepalive`), `service/net/ws.rs` | `crates/net-web/src/feed.rs` |
   | `service/net/rate_limit.rs` | `crates/net-web/src/pace.rs` |
   | start-up steps in `run_gui_with` | `prepare` in `src/lib.rs`, `src/web/mod.rs` |
   | hosts and API keys | `web/worker/src/hosts.ts`, `secrets.ts`, `env.ts` |
   | `src/sync/transport` | `src/sync/transport/d1`, `web/worker/src/sync` |
   | `degenview-eframe` | `crates/patches/degenview-eframe`: the new version's files, with our `now_sec` in `src/web/mod.rs` |

   Dependencies that need raw sockets or the system go under the `not(target_arch = "wasm32")` table.
4. Check the browser build: `. scripts/web-env.sh && cargo check $WEB_CARGO -p degenview-web-app --profile web-dev`.
5. Rewrite the message template: `UPDATE_POT=1 cargo test --lib i18n::tests::the_template_lists`.
6. Run `cargo test --workspace`, and `npm ci && npm test && npx tsc --noEmit` in `web/worker`. Four `layout_tests` fail on
   the web version whatever is merged (`every_module_names_each_module_of_the_crate`,
   `no_layer_imports_a_layer_above_it`, `the_market_crates_depend_on_no_io_crate`,
   `the_market_crates_reach_the_world_only_through_ports`). `the_running_test_binary_is_a_development_build`
   also fails when the target directory is outside the repository. Any other failure is new.
7. Look at it in a browser. `scripts/build-web.sh`, `tools/web-sync/serve.mjs web/dist 8101`, then:
   - `empty.mjs` on the live site for a database of the version in use, `seed.py` to put a chart and a
     script in it, and `shot.mjs` on the live site and on the local one.
   - The new version must open the old database, and draw each script as the live one does.
8. Open a pull request into `web/main`. After it merges, watch "Deploy web" and open the live app.

These tools never let a test reach the sync database. Keep it that way: it holds real drawings.
