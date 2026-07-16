# Greda macOS system integration (S8)

macOS-only (ADR-0007). Swift only lives here — `greda-core` stays platform-free.
The engine is driven as a subprocess (`greda`), never re-implemented.

## Units

| Unit | What | Testable how |
|---|---|---|
| `GredaSpotlightCore` | reads `.greda/<project>.db`; Core Spotlight index + query; zstd-frame artefact preview | `swift test` + `greda-spotlight` CLI |
| `greda-spotlight` | headless CLI: `index` / `query` / `purge` / `preview` | run it |
| `GredaMacKit` | App Intents (Blast radius / Index / Trace) + `AppShortcutsProvider`; Services provider; `GredaCLI`; `GredaDefaults` | `greda-intent-run` + app host |
| `greda-intent-run` | runs the REAL `BlastRadiusIntent` from a terminal | run it |
| `QuickLook/` | `QLPreviewProvider` appex for `.greda/*.zst` | built + embedded in the app; renderer via `greda-spotlight preview` |
| `GredaMacApp/` | minimal app host so App Shortcuts / Services / `greda://` register (full UI is Lane H's S7 shell) | xcodebuild |

The **Connect-an-agent pane is Lane H's** (S7 UI) — not built here. The ADR-0006
CLI logic it wraps already lives in `crates/greda-cli/src/connect.rs`.

## Build & exercise

```sh
cd macos
swift build && swift test                    # core + kit + CLIs, 9 tests

# Core Spotlight cross-repo (the headline)
./scripts/spotlight-gate.sh                  # → bench/results/s8-spotlight.json

# App Intents / Shortcuts
xcodegen generate
xcodebuild -project GredaMac.xcodeproj -scheme GredaMac -configuration Release \
  -derivedDataPath build build               # builds GredaMac.app (+ Metadata.appintents, + QuickLook.appex)
./scripts/shortcuts-gate.sh                  # → bench/results/s8-shortcuts.json

# Quick Look renderer (headless)
.build/debug/greda-spotlight preview <repo>/.greda/graph.db.zst
```

`GredaDefaults` (`~/Library/Application Support/Greda/{current-repo,greda-bin}`)
lets the App Intents target the right repo/binary when invoked with no shell env
(ShortcutsAgent inherits no cwd/PATH).

## What needs a GUI/login session
See `../docs/blockers/s8.md` — App Shortcuts vs the `shortcuts` CLI, the "Allow
Running Scripts" toggle, QuickLook appex registration, and Services invocation.

## Signing
Ad-hoc (`-`) is enough to build/exercise locally. A Developer-ID-signed,
notarised build (authorized) is an S9 concern (ADR-0006).
```
