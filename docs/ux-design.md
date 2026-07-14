# Greda — UI/UX design

Applies to **`greda-ui-macos`** (SwiftUI, first-class). Linux/Windows get the CLI + the engine's embedded web UI, which reuses the same Rust layout code compiled to WASM. See [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]].

## The premise

Upstream's UI is a 3D force-directed graph in a browser tab at `localhost:9749`, shipped as a separate binary variant. It is a README screenshot.

Force-directed 3D is the knowledge-graph demo trap: non-deterministic layout (same graph, different picture every run — so you can never build spatial memory of your own codebase), unreadable past ~2k nodes, and it answers no question anyone asks. **Nobody has ever fixed a bug by rotating a hairball.**

Greda's UI answers four questions and nothing else:

1. *What calls this, and what does it call?* → **Call chain**
2. *If I change this, what breaks — and is it tested?* → **Blast radius**
3. *What is this codebase, structurally?* → **Architecture map**
4. *Where is the symbol I half-remember?* → **Search / Spotlight**

Anything that does not serve one of those four is cut. This list is the scope-creep defence and it is load-bearing.

## Layout

`NavigationSplitView`, three columns. The app talks to `greda-engine` over the loopback admin API — exactly the `svod-ui-macos` → `svod-engine` shape.

**Sidebar** — projects. Per project: name, index freshness (green / amber / stale), node count, and a **provenance bar** — how much of this graph is LSP-resolved versus guessed. That bar is the honesty indicator upstream does not have, and it is a constant, quiet statement about graph quality.

**Content** — the canvas. Four modes, segmented control:

- **Call chain.** Deterministic **Sugiyama layered DAG**, left→right, layer = call depth. Same graph → same picture, every time. **Edge style = provenance**: solid = LSP-resolved, dashed = syntactic, dotted = heuristic. Click → inspector. Double-click → editor, at the line.
- **Blast radius.** Fed by `git diff`. Changed symbols centred, inbound `CALLS` fanning out by depth, coloured by risk. **Test-coverage overlay**: symbols reachable from a `TESTS` edge get a green ring; symbols with none get a red ring. The killer frame: *"you changed 3 things; 2 are covered; this one is not, and 14 call sites depend on it."*
- **Architecture map.** Louvain clusters as boxes (named via MCP sampling), sized by node count, edges by inter-cluster call volume. The **only** place a big-picture view is allowed — and it is 20 boxes, not 50,000 dots.
- **Routes.** A **table**, not a graph. Method / path / handler / call depth / touches-DB / has-test. For a PHP/Laravel codebase this is the highest-value single screen in the app, and it is a table because tables are how you scan 200 routes.

**Inspector** — the selected symbol. Signature with LSP-resolved types, docblock, callers, callees, defining file, git blame (last touched, by whom, which commit), **co-change partners** (`FILE_CHANGES_WITH` — *"this file changes with these 3 others 80% of the time"*, a phenomenally useful and underrated signal), test coverage, and the `greda://` resource URI with a copy button — paste straight into an agent.

## Rendering

- SwiftUI `Canvas` up to ~3k nodes; `MTKView` beyond.
- **Layout runs in Rust** (`greda-core::layout`), not Swift — Sugiyama layer assignment + crossing minimisation. Called over the admin API, or compiled to WASM for the web UI. **One implementation, two renderers.**
- **60 fps pan/zoom is non-negotiable.** A graph tool that stutters is a graph tool nobody opens twice.

## System integration — the part that justifies a native app

None of this is possible in a browser tab. This is the whole argument for `greda-ui-macos` existing.

| Surface | Behaviour |
|---|---|
| **MenuBarExtra** | Index status per project, "reindex", live token-savings counter, quick-search field. Greda is *mostly* a menu-bar app; the window is for when you need the canvas. |
| **Core Spotlight** | Every symbol in every indexed repo is Spotlight-indexed. `⌘Space` → `recalculate` → straight into Greda's inspector, or straight into the editor. **Cross-repo symbol search from anywhere in macOS.** No other code-graph tool does this. Do not cut it. |
| **Quick Look extension** | Preview `.greda/graph.db.zst` in Finder — node counts, top clusters, freshness — without opening anything. |
| **App Intents / Shortcuts** | `Index repository`, `Trace symbol`, `Blast radius of working diff`. Callable from Raycast, Alfred, Terminal (`shortcuts run`), Automator, Siri. **This is how Greda becomes a keystroke instead of an app.** |
| **Editor deep links** | `vscode://file/{path}:{line}`, `cursor://`, `zed://`, `phpstorm://`, `jetbrains://`. Node → editor, one click. Configurable default. |
| **Drag & drop** | Folder onto the dock icon → index. |
| **Services menu** | Select a symbol name in *any* app → right-click → "Trace in Greda". |
| **Notifications** | Index complete. Or, on a watched branch: **"`OrderService::recalculate` changed and has no test coverage."** Proactive, not passive. |
| **`⌘K` command palette** | Symbols, projects, actions. |

## Connect-an-agent pane

Upstream's installer silently rewrites 11 agent config files. Greda does not.

A settings pane lists detected agents (Claude Code, Codex, opencode, Zed, VS Code, Cursor, OpenClaw). For each: **the exact JSON it will write, the exact path, and a diff**, plus a Connect button. One click, per agent, informed.

Slower than `curl | bash`. Also the only version a signed, notarised app can ship, and the only version compatible with the governance posture the rest of the portfolio is sold on. **The friction is the feature.**

## Onboarding — 60 seconds

1. Launch → *"Drop a folder, or pick one."* Security-scoped bookmark taken.
2. T0 index runs. Progress in the menu bar. **The Routes table is populated and useful within seconds**, before embeddings or LSP have run.
3. Toast: *"Graph ready. 14,203 symbols. Connect an agent?"* → Connect pane.
4. In the background, LSP resolution and embeddings fill in. The provenance bar climbs from grey to solid. **The user watches the graph get smarter** — a small, honest, satisfying piece of feedback no CLI can give.

## Accessibility & polish

- Full keyboard navigation of the canvas — arrow keys traverse edges. Genuinely faster than a mouse for call chains.
- VoiceOver labels on nodes ("Function recalculate, 14 callers, LSP-resolved").
- **Colour is never the only channel**: provenance is line-style *and* colour; risk is shape *and* colour.
- Light and dark both correct on day one, not as a later patch.
