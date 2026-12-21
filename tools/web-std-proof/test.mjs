// Loads the proof page in headless Chrome, prints every console line, writes logs/browser.log and
// logs/screenshot.png, and exits non-zero if a PROOF line failed or one is missing.
// node test.mjs [port] [--gl]   (--gl: no WebGPU, so wgpu falls back to WebGL2)
import { createRequire } from "node:module";
import fs from "node:fs";
const require = createRequire(new URL("./tools/node/", import.meta.url));
const puppeteer = require("puppeteer-core");
const port = Number(process.argv.find((a) => /^\d+$/.test(a)) || 8123);
const gl = process.argv.includes("--gl");
const args = ["--no-sandbox", "--headless=new", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"];
if (!gl) args.push("--enable-unsafe-webgpu", "--enable-features=Vulkan", "--use-webgpu-adapter=swiftshader");
const expected = ["isolated", "main-thread", "prewarm", "instant", "systemtime", "instant-across-threads", "contention", "channel-stress",
  "condvar", "nested-spawn", "sync-xhr", "recv-timeout", "sync-channel", "on-demand-while-main-spins", "panic-join",
  "spawn-async", "repaint-request", "eframe-start", "eframe-frame"];
const browser = await puppeteer.launch({ executablePath: "/usr/bin/google-chrome", args });
const page = await browser.newPage();
await page.setViewport({ width: 900, height: 500 });
const lines = [`chrome flags: ${args.join(" ")}`];
const proofs = new Map();
page.on("console", (m) => {
  const text = `[${m.type()}] ${m.text()}`;
  lines.push(text); console.log(text);
  const match = m.text().match(/^PROOF (\S+) (ok|FAIL)/);
  if (match) proofs.set(match[1], match[2]);
});
page.on("pageerror", (e) => { const t = `[pageerror] ${e.stack || e.message}`; lines.push(t); console.log(t); });
page.on("workercreated", (w) => lines.push(`[worker] ${w.url().slice(0, 60)}`));
await page.goto(`http://127.0.0.1:${port}/`);
const deadline = Date.now() + 90_000;
while (Date.now() < deadline && !expected.every((n) => proofs.has(n))) await new Promise((r) => setTimeout(r, 250));
await new Promise((r) => setTimeout(r, 1500));
fs.mkdirSync("logs", { recursive: true });
await page.screenshot({ path: `logs/screenshot${gl ? "-gl" : ""}.png` });
const missing = expected.filter((n) => !proofs.has(n));
const failed = [...proofs].filter(([, v]) => v !== "ok").map(([k]) => k);
lines.push(`SUMMARY ok=${[...proofs.values()].filter((v) => v === "ok").length} failed=${failed.join(",") || "-"} missing=${missing.join(",") || "-"}`);
console.log(lines.at(-1));
fs.writeFileSync(`logs/browser${gl ? "-gl" : ""}.log`, lines.join("\n") + "\n");
await browser.close();
process.exit(failed.length || missing.length ? 1 : 0);
