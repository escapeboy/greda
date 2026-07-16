// Shared wasm-layout binding. Instantiates the greda-core Sugiyama layout
// compiled to WASM and drives it over the minimal linear-memory ABI
// (galloc / gdealloc / glayout). Used by both the browser UI (main.js) and the
// Node cross-check harness — one binding, so the browser and Node WASM paths are
// literally the same code over the same .wasm.

export async function instantiate(wasmBytes) {
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  return instance.exports;
}

// Run the shared Sugiyama layout and return the WASM module's RAW JSON string
// (from Rust `serde_json`), byte-preserving its float formatting (e.g. `12320.0`).
// Use this for artefact dumps: re-serialising through JS `JSON.stringify` would
// strip `.0` from integer-valued floats and diverge from the native dump.
export function layoutJson(exports, subgraph) {
  const input = JSON.stringify({ nodes: subgraph.nodes, edges: subgraph.edges });
  const inBytes = new TextEncoder().encode(input);
  const inPtr = exports.galloc(inBytes.length);
  new Uint8Array(exports.memory.buffer, inPtr, inBytes.length).set(inBytes);
  const outPtr = exports.glayout(inPtr, inBytes.length);
  const view = new DataView(exports.memory.buffer);
  const jsonLen = view.getUint32(outPtr, true);
  const json = new TextDecoder().decode(
    new Uint8Array(exports.memory.buffer, outPtr + 4, jsonLen),
  );
  exports.gdealloc(inPtr, inBytes.length);
  exports.gdealloc(outPtr, 4 + jsonLen);
  return json;
}

// Run the shared Sugiyama layout over `{nodes, edges}`. Returns [{id,layer,x,y}].
export function layout(exports, subgraph) {
  const input = JSON.stringify({ nodes: subgraph.nodes, edges: subgraph.edges });
  const inBytes = new TextEncoder().encode(input);

  const inPtr = exports.galloc(inBytes.length);
  new Uint8Array(exports.memory.buffer, inPtr, inBytes.length).set(inBytes);

  const outPtr = exports.glayout(inPtr, inBytes.length);
  // Re-read memory AFTER glayout — allocation may have grown (detached) the buffer.
  const view = new DataView(exports.memory.buffer);
  const jsonLen = view.getUint32(outPtr, true);
  const jsonBytes = new Uint8Array(exports.memory.buffer, outPtr + 4, jsonLen);
  const json = new TextDecoder().decode(jsonBytes);

  exports.gdealloc(inPtr, inBytes.length);
  exports.gdealloc(outPtr, 4 + jsonLen);
  return JSON.parse(json);
}
