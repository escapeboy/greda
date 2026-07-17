# S7 UI screenshots

Real screenshots of the **native** `greda-ui-macos` SwiftUI app, in the fleet
visual language shared with `svod-ui-macos` (same design tokens: dark-first
surfaces, one indigo accent, 8pt grid, SF Pro / SF Mono, Card / SectionLabel /
StatusPill components).

All five are rendered from the actual SwiftUI view hierarchy via `ImageRenderer`
(offscreen rasterisation — TCC-free, no screen-recording permission), driven by
`GREDA_RENDER=all`. The live app composes these same views in a
`NavigationSplitView` + `MenuBarExtra`; for the stills they are laid out in a
fixed 1280×820 window frame so ImageRenderer has a concrete size. Data is the real
koel-app export (`greda ui-export`): 500-node CALLS subgraph, native
`greda_core::layout` positions, TESTS-derived coverage.

| File | View | Notes |
|---|---|---|
| `s7-view-callchain.png` | **Call chain** | Native. Sugiyama layers (engine-computed positions), edge style = provenance (dashed = syntactic — koel is 0% LSP), root node highlighted, inspector shows the selected symbol. Zoomed to a legible slice (a 298-caller hub is genuinely very wide; the live app pans/zooms). |
| `s7-view-blast.png` | **Blast radius** | Native. Green rings = test-covered, red rings = uncovered (real TESTS data), over the same layout. |
| `s7-view-arch.png` | **Architecture** | Native. Community boxes sized by node count. Honestly labelled as a namespace-prefix proxy (koel's PHP graph has no community edges yet). |
| `s7-view-routes.png` | **Routes** | Native. A TABLE, never a graph. koel registers routes dynamically so the syntactic index has no Route nodes — honest empty state with the intended columns (method · path · handler · depth · db · test). |
| `s7-view-connect.png` | **Connect an agent** | Native. Repository = Choose-folder + security-scoped bookmark (ADR-0006). Per-agent cards with exact path, exact JSON/TOML in a syntax-highlighted code container + Copy, writable / Not-auto-writable pills, per-agent Connect. Nothing is written until Connect is pressed. |

Regenerate:

```sh
cd greda-ui-macos && swift build -c release
# bundle (once): .build/Greda.app with Contents/{MacOS/Greda, Info.plist}
GREDA_RENDER=all GREDA_OUT=../bench/results/s7-screens \
GREDA_REPO=<repo-root> .build/Greda.app/Contents/MacOS/Greda
```
