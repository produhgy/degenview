// empty.mjs <site> <out.sqlite>: starts the app with nothing saved and keeps the database it makes.
// Pointed at the live site it gives a database of the version in use, to test the upgrade with.
import {createRequire} from "node:module"; import fs from "node:fs";
const {chromium}=createRequire("/opt/x.js")("playwright"); const [,,site,out]=process.argv;
const b=await chromium.launch({args:["--use-gl=angle","--use-angle=swiftshader","--enable-unsafe-swiftshader"]});
const p=await b.newPage({viewport:{width:1280,height:800}});
await p.route(/\/sync\//,r=>r.abort()); await p.addInitScript(()=>{window.prompt=()=>null});
await p.goto(site); await p.waitForTimeout(20000);
const text=await p.evaluate(async()=>{ const ask=q=>new Promise((r,j)=>{q.onsuccess=()=>r(q.result);q.onerror=()=>j(q.error)});
  const db=await ask(indexedDB.open("degenview")); const v=new Uint8Array(await ask(db.transaction("images").objectStore("images").get("degenview.sqlite")));
  let s=""; for(let i=0;i<v.length;i+=8192) s+=String.fromCharCode(...v.subarray(i,i+8192)); return btoa(s); });
fs.writeFileSync(out,Buffer.from(text,"base64")); await b.close();
