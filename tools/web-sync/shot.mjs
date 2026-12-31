// shot.mjs <site> <seed.sqlite> <out.png> [dismiss]: opens the app on a saved database and takes a picture.
// /sync is blocked, so nothing reaches the real sync data. "dismiss" clicks away the "New in DegenView" sheet.
import {createRequire} from "node:module"; const require=createRequire("/opt/x.js"); const {chromium}=require("playwright"); import fs from "node:fs";
const [,,base,seed,out,dismiss]=process.argv;
const b=await chromium.launch({args:["--use-gl=angle","--use-angle=swiftshader","--enable-unsafe-swiftshader"]});
const p=await b.newPage({viewport:{width:1280,height:800}}); 
await p.route(/\/sync\//,r=>r.abort());
await p.route("**/seed",r=>r.fulfill({body:"<html></html>",contentType:"text/html",headers:{"Cross-Origin-Opener-Policy":"same-origin","Cross-Origin-Embedder-Policy":"require-corp"}}));
await p.addInitScript(()=>{window.prompt=()=>null});
await p.goto(base+"/seed"); await p.evaluate(async b64=>{const u=Uint8Array.from(atob(b64),c=>c.charCodeAt(0)); const o=await new Promise((r,j)=>{const q=indexedDB.open("degenview",1);q.onupgradeneeded=()=>q.result.createObjectStore("images");q.onsuccess=()=>r(q.result);q.onerror=()=>j(q.error)}); await new Promise((r,j)=>{const t=o.transaction("images","readwrite");t.objectStore("images").put(u,"degenview.sqlite");t.oncomplete=r;t.onerror=()=>j(t.error)}); o.close();},fs.readFileSync(seed).toString("base64"));
p.on("console",m=>{const t=m.text(); if(/panick|error|main thread waited/i.test(t)) console.log(out,"C",t.slice(0,250))}); p.on("pageerror",e=>console.log(out,"E",String(e).slice(0,300)));
await p.goto(base+"/"); await p.waitForFunction(()=>!document.getElementById("status"),null,{timeout:60000});
await p.waitForTimeout(5000); if(dismiss){await p.mouse.click(877,691); await p.waitForTimeout(1500);} await p.waitForTimeout(40000); await p.mouse.move(700,300); await p.waitForTimeout(1500);
await p.screenshot({path:out}); await b.close();
