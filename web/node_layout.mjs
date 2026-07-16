// Node cross-check: run the WASM Sugiyama layout over the shared koel subgraph
// and write s7-wasm-positions.json. Node's WebAssembly runs the identical .wasm
// the browser loads, so this is a faithful (and deterministic) WASM-path dump.
//
//   node web/node_layout.mjs <subgraph.json> <wasm-positions-out.json>
import { readFileSync, writeFileSync } from 'node:fs';
import { instantiate, layoutJson } from './wasm_layout.mjs';

const [subgraphPath, outPath] = process.argv.slice(2);
const subgraph = JSON.parse(readFileSync(subgraphPath, 'utf8'));
const wasmBytes = readFileSync(new URL('./greda_wasm.wasm', import.meta.url));

const exports = await instantiate(wasmBytes);
// Write the WASM module's RAW JSON verbatim — its Rust serde_json float
// formatting (`12320.0`) matches the native dump, so the referee's
// serde_json::Value comparison (which distinguishes int 12320 from float 12320.0)
// sees them as identical.
const json = layoutJson(exports, subgraph);
writeFileSync(outPath, json);
console.error(`node_layout: ${JSON.parse(json).length} positions -> ${outPath}`);
