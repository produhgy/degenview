// serve.mjs <dist dir> <port>: a local copy of the site with isolation headers, /relay/http to public hosts, /sync refused
import http from "node:http"; import fs from "node:fs"; import path from "node:path"; import {execFile} from "node:child_process";
const [,, root, port]=process.argv; const T={".html":"text/html",".js":"text/javascript",".wasm":"application/wasm"};
const H={"Cross-Origin-Opener-Policy":"same-origin","Cross-Origin-Embedder-Policy":"require-corp","Cross-Origin-Resource-Policy":"same-origin"};
let log=[]; const OK=["data-api.binance.vision","api.binance.com","query1.finance.yahoo.com"];
http.createServer((q,r)=>{ const p=new URL(q.url,"http://x").pathname;
 if(p==="/log"){ r.writeHead(200,H); r.end(JSON.stringify(log)); log=[]; return; }
 if(p==="/relay/config"){ r.writeHead(200,{...H,"Content-Type":"application/json"}); return r.end('{"secrets":[],"oanda_account":null,"oanda_practice":false}'); }
 if(p==="/relay/http"){ let b=""; q.on("data",d=>b+=d); q.on("end",()=>{ const e=JSON.parse(b); const h=new URL(e.url).hostname; const t=Date.now();
   if(!OK.includes(h)||e.method!=="GET"){ r.writeHead(403,{...H,"Content-Type":"application/json"}); return r.end(JSON.stringify({error:"host_not_allowed",detail:h})); }
   execFile("curl",["-sS","-m","15","-w","\n%{http_code}",e.url],{maxBuffer:1<<28},(x,o)=>{ log.push([t,Date.now()-t,e.url]); 
     const i=o.lastIndexOf("\n"); const s=+o.slice(i+1)||502; r.writeHead(200,{...H,"Content-Type":"application/json"}); r.end(JSON.stringify({status:s,headers:[["content-type","application/json"]],body:o.slice(0,i)})); }); }); return; }
 if(p.startsWith("/sync")||p.startsWith("/relay")){ r.writeHead(503,H); return r.end("{}"); }
 const f=path.join(root,p==="/"?"index.html":p); if(!fs.existsSync(f)||fs.statSync(f).isDirectory()){ r.writeHead(404,H); return r.end(); }
 r.writeHead(200,{...H,"Content-Type":T[path.extname(f)]||"application/octet-stream"}); fs.createReadStream(f).pipe(r);
}).listen(+port,"127.0.0.1");
