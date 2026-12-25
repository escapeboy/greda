# Greda — UI/UX design

Applies to **`greda-ui-macos`** (SwiftUI, first-class). Linux/Windows get the CLI + the engine's embedded web UI, which reuses the same Rust layout code compiled to WASM. See [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]].

## The premise

Upstream's UI is a 3D force-directed graph in a browser tab at `localhost:9749`, shipped as a separate binary variant. It is a README screenshot.

Force-directed 3D is the knowledge-graph demo trap: non-deterministic layout (same graph, different picture every run — so you can never build spatial memory of your own codebase), unreadable past ~2k nodes, and it answers no question anyone asks. **Nobody has ever fixed a bug by rotating a hairball.**

The lesson generalises further than upstream's hairball, and Greda learned it the hard way driving the real app on real repos: **a node-graph is the wrong shape for a call chain too.** "What calls `make`" is 298 callers hanging off one node — a 2-layer star that smears into an unreadable horizontal band no matter how it is laid out. What the developer actually wants is a *list* they can scan, sort, and jump from. So Greda is **list-first and search-first**. The node-graph survives in exactly one place — the Architecture / Overview map, where ~20 module boxes genuinely are a picture worth seeing. Everywhere else the answer is a list, a table, or a jump.

Greda's UI answers four questions and nothing else:

1. *Where is the symbol I half-remember?* → **Search / Spotlight** — the front door
2. *What calls this, and what does it call?* → **Call chain** — a list
3. *If I change this, what breaks — and is it tested?* → **Blast radius** — a list + coverage
4. *What is this codebase, structurally?* → **Architecture / Overview** — the one real graph

Anything that does not serve one of those four is cut. This list is the scope-creep defence and it is load-bearing.

## Layout

`NavigationSplitView`, three columns. The app talks to `greda-engine` over the loopback admin API — exactly the `svod-ui-macos` → `svod-engine` shape.

**Sidebar** — projects. Per project: name, index freshness (green / amber / stale), node count, and a **provenance bar** — how much of this graph is LSP-resolved versus guessed. That bar is the honesty indicator upstream does not have, and it is a constant, quiet statement about graph quality.

**Content** — the canvas. Five modes, segmented control. Four are lists or tables; one is the graph.

- **Call chain.** A **list**, not a node-graph: the selected symbol at the top, then "who calls this" and "what this calls" as two scannable sections, one row per edge. **Provenance per row** — a dot / line-style marks each edge solid = LSP-resolved, dashed = syntactic, dotted = heuristic. Tap a row → re-root there (walk the chain); the row carries file:line → jump to the editor. A high fan-in hub (hundreds of callers) collapses to **callers-by-directory** buckets expanded on demand — 298 callers become 29 directories, not a 298-node band. A genuine deep multi-layer chain may still render as a deterministic Sugiyama DAG, but that is the exception, not the headline.
- **Blast radius.** The same list, fed by `git diff`: changed symbols and their impact set, each caller tagged **covered / uncovered** from `TESTS` edges. The killer frame stays — *"you changed 3 things; 2 are covered; this one is not, and 14 call sites depend on it"* — as a sentence and a list, because that is what you act on.
- **Overview / Architecture map.** The **one** place a graph earns its place: modules (directories) as cards in layers, with an arrow from each module to what it uses, so entry points are at the top and the foundation at the bottom. ~20 cards, not 50,000 dots. Dependencies come from imports and route handlers as well as calls, because a call known only by a bare name does not say which module it goes to. Selecting a card highlights what it uses and what uses it. The "see my project from above" view.
- **Routes.** A **table**, not a graph. Method / path / handler / call depth / touches-DB / has-test. For a PHP/Laravel codebase this is the highest-value single screen in the app, and it is a table because tables are how you scan 200 routes.

**Inspector** — the selected symbol. Signature with LSP-resolved types, docblock, callers, callees, defining file, git blame (last touched, by whom, which commit), **co-change partners** (`FILE_CHANGES_WITH` — *"this file changes with these 3 others 80% of the time"*, a phenomenally useful and underrated signal), test coverage, and the `greda://` resource URI with a copy button — paste straight into an agent.

## Rendering

- The list / table views (Call chain, Blast radius, Routes) are plain SwiftUI — scannable, keyboard-navigable, no layout engine involved. This is most of the app.
- The **one graph** (Overview / Architecture) uses SwiftUI `Canvas`; `MTKView` beyond ~3k nodes. Its **layout runs in Rust** (`greda-core::layout`), not Swift — called over the admin API, or compiled to WASM for the web UI. **One implementation, two renderers.**
- **60 fps pan/zoom on the graph is non-negotiable.** A graph tool that stutters is a graph tool nobody opens twice.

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

## Resolution is on-demand, and the UI says so

The graph starts **syntactic** — call edges are bare-name matches, so on a fresh index a hub like `make` shows callers that are really `Container::make`, `View::make`, and `Factory::make` collapsed together. That is a *shadow* of the real graph, and the provenance bar reports it honestly (grey / dashed = guessed). The fix is real LSP resolution ([[projects/greda/docs/adr/0004-real-lsp-not-hybrid-lsp|ADR-0004]]), but resolving a whole repo up front is minutes of language-server round-trips no one waits for.

So resolution is **scoped and on-demand**. When you open a symbol, a *"Resolve types"* affordance runs the language server over *that symbol's neighbourhood only* — its callers and callees, seconds not minutes — and the list redraws with solid, type-exact edges: `make`'s bare-name callers collapse to the handful that really call *this* `make`. The developer resolves what they are looking at, watches it sharpen, and never pays for the 4.8M nodes they did not ask about. **This is the metric that matters ([[projects/greda/README|README]]): time-to-first-useful-query, not time-to-full-index.** The provenance bar is therefore not just an honesty indicator — it is an *action*.

## Accessibility & polish

- Full keyboard navigation of the canvas — arrow keys traverse edges. Genuinely faster than a mouse for call chains.
- VoiceOver labels on nodes ("Function recalculate, 14 callers, LSP-resolved").
- **Colour is never the only channel**: provenance is line-style *and* colour; risk is shape *and* colour.
- Light and dark both correct on day one, not as a later patch.
