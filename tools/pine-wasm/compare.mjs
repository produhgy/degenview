// Runs every script natively and in WebAssembly (Node) and compares the reports.
import { readdirSync, readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const [pkg, native, dir, bars = '5000'] = process.argv.slice(2);
const wasm = require(pkg);
const rows = [];
for (const file of readdirSync(dir).filter(f => f.endsWith('.pine')).sort()) {
  const src = readFileSync(`${dir}/${file}`, 'utf8');
  const n = JSON.parse(execFileSync(native, [`${dir}/${file}`, bars], { maxBuffer: 1 << 28 }));
  const w = JSON.parse(wasm.run_script(src, Number(bars)));
  const same = n.status === w.status && n.output_digest === w.output_digest &&
    JSON.stringify(n.diagnostics) === JSON.stringify(w.diagnostics);
  const values = n.plots.reduce((a, p) => a + p.values.filter(v => v !== null).length, 0);
  rows.push({ file, status: n.status, same, plots: n.plots.length, values, counts: Object.entries(n.counts).filter(([,v])=>v).map(([k,v])=>`${k}=${v}`).join(' '), native_ms: n.elapsed_ms.toFixed(0), wasm_ms: w.elapsed_ms.toFixed(0), diag: n.status === 'ok' ? '' : n.diagnostics.join('; ').slice(0, 120) });
}
console.table(rows);
console.log(`${rows.filter(r => r.same).length}/${rows.length} identical`);
