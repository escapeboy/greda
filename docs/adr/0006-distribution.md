# ADR-0006 — Distribution, sandboxing, and agent configuration

**Status:** Accepted · **Date:** 2026-07-14

## Context

Upstream distributes via `curl -fsSL … | bash`, and its `install` command **auto-detects 11 coding agents and writes into their config files**: `.claude/.mcp.json` + 4 Skills + a `PreToolUse` hook intercepting `Grep`/`Glob`; `.codex/config.toml` + `AGENTS.md` + a `SessionStart` hook; `.gemini/settings.json` + a `BeforeTool` hook; Zed, OpenCode, Antigravity, Aider, KiloCode, VS Code, OpenClaw, Kiro.

Their README pre-emptively defends it: *"This tool reads your codebase and writes to your agent configuration files. That is what it is designed to do."* The Claude shim is still named `cbm-code-discovery-gate` — a name that says "I gate your tool calls" — with a paragraph explaining that despite the name it never gates.

## Decision

### Engine — all platforms

- **Single static binary.** `cargo build --release --target …` for `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`.
- Channels: GitHub Releases, **Homebrew** (formula + cask), `cargo install greda`, and a `.deb`/`.rpm`. Not npm, not PyPI — those are upstream's distribution-by-desperation channels and they add nothing.
- SHA-256 checksums, **SLSA L3 provenance**, **Sigstore cosign** keyless signatures on every artefact. Copy upstream's release-workflow shape; they did this properly.
- Service registration: `SMAppService.agent` (macOS), systemd user unit (Linux), Windows Service — **all opt-in, via `greda service install`**, never dropped by an installer.

### macOS app

- **Developer ID signed + notarised + stapled.** Sparkle for updates; Homebrew cask secondary.
- **Not App Store sandboxed.** Hardened Runtime **on**. Folder access via **security-scoped bookmarks**, granted explicitly per project, persisted across launches.
- sqlite-vec statically linked → **no `com.apple.security.cs.disable-library-validation` entitlement**.

### Agent configuration — the hard rule

**Greda never writes to an agent's config file without an explicit, per-agent, informed click.** The Connect pane shows the exact JSON, the exact target path, and a diff. One agent, one click.

- **No `PreToolUse` hooks. Ever.** Greda does not intercept another tool's calls.
- **No `curl | bash`.**
- CLI equivalent: `greda connect claude-code --print` (dumps the JSON to stdout) and `greda connect claude-code --write` (explicit flag, prints the diff first and asks).

## Rationale

### Why not App Store sandboxed

A sandboxed app cannot read arbitrary source trees, cannot spawn language-server subprocesses, and cannot run a background agent that outlives it. All three are core. **The App Store is not an option**; this decision is made *for* us, and it is written down so it is not relitigated. Cost: an Apple Developer account (€99/yr) and a notarisation step in CI. Budget it.

### Why the installer behaviour is non-negotiable

Silently rewriting eleven applications' configuration files, installing hooks that intercept another tool's `Grep` and `Glob` calls, and shipping a binary named `*-gate` that the docs must explain does not gate — that shape is indistinguishable from malware from the outside, and the README's defensive framing shows they know it.

Three reasons, in order of force:

1. **It contradicts the fleet's own thesis.** [[projects/lattice/README|Lattice]] is a governance runtime built on the argument that agent actions must be classified, gated and audited. Shipping a tool that mutates 11 config files from a `curl | bash` is a direct contradiction of the position the entire portfolio is sold on. **This alone settles it.**
2. **It is incompatible with a notarised app.** Signed apps that mutate other apps' configs without consent are exactly what Gatekeeper exists to surface.
3. **It is a support nightmare.** Eleven config formats, each with its own schema drift.

### The friction is the feature

The Connect pane is slower than `curl | bash`. It is also the only version that can be honestly described to a security-conscious buyer — and Greda's plausible market (EU-regulated, sovereignty-conscious teams; the same wedge already identified for FleetQ) will **prefer** it. *"We show you exactly what we write, and you click"* is a sales line, not an apology.

## Security posture

Adopted from upstream where they got it right, and hardened where they did not:

- **100% local. Zero telemetry.** Non-negotiable, and stated as prominently as they state it.
- **Path jail** — `GREDA_ALLOWED_ROOT` (upstream's `CBM_ALLOWED_ROOT`), plus security-scoped bookmarks on macOS. `greda_projects(action: index)` cannot escape granted roots even when driven by an untrusted agent. Symlinks and `..` resolved before the check.
- **MCP bearer token in the OS keystore** — Keychain / libsecret / DPAPI. **Never in a dotfile.** (This is the fix for the exact class of finding already hit in the `~/.claude/settings.json` plaintext-PAT audit. Do not repeat it in our own product.)
- **Loopback only.** `127.0.0.1:7749`. No `0.0.0.0`, no LAN exposure, **no config option to enable it.**
- **Degraded-status honesty** — adopt `CBM_DUMP_VERIFY_MIN_RATIO`: if persisted node count falls below a fraction of committed nodes, return `status: "degraded"`, not a silent success.

## Rejected alternatives

| Option | Why not |
|---|---|
| App Store, sandboxed | Cannot read source trees, spawn LSPs, or run a background agent. Product-fatal. |
| `curl \| bash` + auto-config, like upstream | Contradicts the governance thesis the rest of the portfolio is sold on. |
| Unsigned binary | Gatekeeper friction, and no honest security story. |
| npm / PyPI distribution (upstream does both) | Shipping a Rust binary through a JS package manager is a smell. Homebrew + cargo + releases cover the actual users. |
