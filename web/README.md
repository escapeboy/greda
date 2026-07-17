# Greda web UI (S7)

The embedded web UI. It **renders** layout computed by `greda-core::layout`; it
does not compute layout itself. `crates/greda-wasm` `#[path]`-includes the exact
`greda-core` `layout.rs`/`model.rs` source and compiles it to
`wasm32-unknown-unknown`, so the browser and the native macOS app run the *same*
Sugiyama implementation — which is why `s7-native-positions.json` and
`s7-wasm-positions.json` are byte-identical (the S7 `native-wasm-parity` gate).

Four views only (see `docs/ux-design.md`): **call chain** (Sugiyama; edge style =
provenance), **blast radius** (red/green test-coverage rings), **architecture map**
(community boxes), **routes** (a table).

## Reproduce the artefacts

```sh
# 1. Build the WASM layout module (target added once: rustup target add wasm32-unknown-unknown)
cargo build -p greda-wasm --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/greda_wasm.wasm web/greda_wasm.wasm

# 2. Index the real koel corpus, then extract the shared subgraph + native layout
greda index /Users/katsarov/htdocs/greda-corpora-s5/koel-app --mode full
greda ui-export \
  --db /Users/katsarov/htdocs/greda-corpora-s5/koel-app/.greda/koel-app.db \
  --subgraph web/s7-koel-subgraph.json \
  --positions bench/results/s7-native-positions.json \
  --coverage web/s7-koel-coverage.json

# 3. WASM layout of the SAME subgraph (Node runs the identical .wasm the browser loads)
node web/node_layout.mjs web/s7-koel-subgraph.json bench/results/s7-wasm-positions.json

# 4. Serve + open the UI at :7748
python3 -m http.server 7748 --bind 127.0.0.1 -d web
#    -> http://127.0.0.1:7748/  (fps benchmark runs on load; window.__s7.fps)

# 5. Referee
cargo run -p greda-bench -- gate S7
```

## Files

| File | Role |
|---|---|
| `index.html` / `main.js` | the four-view UI + fps benchmark |
| `wasm_layout.mjs` | shared WASM ABI binding (browser + Node) |
| `node_layout.mjs` | dumps `s7-wasm-positions.json` from the WASM path |
| `s7-koel-subgraph.json` | shared layout **input** (real koel CALLS subgraph) |
| `s7-koel-coverage.json` | test-coverage sidecar for the blast-radius rings |
| `greda_wasm.wasm` | build output (gitignored; step 1) |
