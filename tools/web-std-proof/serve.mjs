// Serves www/ with the headers threads need (COOP same-origin, COEP require-corp) and /ping.
// node serve.mjs [port]
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import url from "node:url";
const root = path.join(path.dirname(url.fileURLToPath(import.meta.url)), "www");
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".ts": "text/plain" };
const port = Number(process.argv[2] || 8123);
http.createServer((req, res) => {
  const headers = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cross-Origin-Resource-Policy": "same-origin",
    "Cache-Control": "no-store",
  };
  const pathname = decodeURIComponent(new URL(req.url, "http://x").pathname);
  if (pathname === "/ping") { res.writeHead(200, { ...headers, "Content-Type": "text/plain" }); return res.end("pong"); }
  const file = path.join(root, pathname === "/" ? "index.html" : pathname);
  if (!file.startsWith(root) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) { res.writeHead(404, headers); return res.end("not found"); }
  res.writeHead(200, { ...headers, "Content-Type": types[path.extname(file)] || "application/octet-stream" });
  fs.createReadStream(file).pipe(res);
}).listen(port, "127.0.0.1", () => console.log(`serving ${root} on http://127.0.0.1:${port}`));
