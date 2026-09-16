# ADR-0011 — Dual-format MCP: serve 2026-07-28 statelessly beside the 2025-11-25 handshake

**Status:** Accepted (2026-08-13) · **Date:** 2026-08-13
**Extends:** [[0006-distribution]] (the loopback-only HTTP transport and its
keystore Bearer token are unchanged; this ADR only changes what travels *over* it).

## Context

MCP **2026-07-28** (final, released 2026-07-28) reshapes the message layer in four
ways that are not backward compatible on the wire:

- **SEP-2575** removes the `initialize`/`initialized` handshake. `protocolVersion`,
  `clientInfo` and `clientCapabilities` now ride in `params._meta` on *every*
  request, under the reserved `io.modelcontextprotocol/*` keys. A server **MUST**
  implement `server/discover`, which returns what `initialize` used to.
- **SEP-2567** removes `Mcp-Session-Id` and protocol-level sessions outright. Every
  request must be self-contained.
- **SEP-2243** mirrors body fields into `MCP-Protocol-Version`, `Mcp-Method` and
  `Mcp-Name` headers on Streamable HTTP, and requires the server to **reject** a
  header/body mismatch with `400` + JSON-RPC `-32020`.
- **SEP-2549** adds `ttlMs` + `cacheScope` to cacheable results, and `resultType` to
  *every* result. On `ListToolsResult` all four are **required**.

Greda cannot simply move: agents in the field (Claude Code among them) still open
with `initialize`. Both formats have to work, and the format has to be decided from
the message itself, because there is no longer a handshake to negotiate it.

`rmcp` 2.2 — the SDK the server is built on — is only **half** ready. It knows the
version string (`ProtocolVersion::V_2026_07_28`), carries the SEP-2575 `_meta`
accessors, and has a stateless Streamable-HTTP mode. But its result types are still
the 2025 shapes: `ListToolsResult` is an exhaustive struct of
`{_meta, nextCursor, tools}` with **no way to express** the now-required
`ttlMs`/`cacheScope`/`resultType`, and `server/discover` is not a routed method.
Its `RequestContext`/`Peer` cannot be constructed outside its own service loop, so
the handler methods cannot be driven directly either.

## Decision

**Add a stateless dispatcher beside `rmcp`, and route per message. Do not replace,
fork, or upgrade `rmcp`.**

1. **`greda-mcp::protocol`** implements the 2026-07-28 message layer over
   `serde_json` values: `_meta` parsing, `server/discover`, SEP-2243 header
   validation, and the SEP-2549 result envelope. It holds no cross-request state,
   which is what SEP-2567 demands anyway.
2. **The legacy path stays exactly as it was** — the same `rmcp` handler, with its
   elicitation, progress notifications and session management untouched. A
   2025-11-25 client's bytes take the identical route they took before.
3. **Format detection is per message, on two independent signals:** the method is
   `server/discover` (2026-only), or `params._meta` carries
   `io.modelcontextprotocol/protocolVersion` (the carrier that replaced the
   handshake). A legacy client opens with `initialize` and sets neither, so the two
   formats are distinguishable with no negotiated state.
4. **Business logic is shared, not duplicated.** The tool/resource handlers were
   split into session-free cores called by both paths, so the two formats cannot
   drift in what they answer — only in how it is framed.
5. **On stdio the *first* message routes the connection**, because that is exactly
   the message the formats disagree about. The peeked line is replayed into `rmcp`
   for legacy clients, so nothing is lost.
6. **Session-dependent behaviour degrades rather than fails.** Elicitation
   (`greda_read` ambiguity) and progress (`greda_projects index`) need a live peer
   to talk back to; a stateless request has none by construction. Those two tools
   fall back to their session-free core instead of erroring.

`ttlMs` for the catalogues is **86 400 000 ms (24 h)** with `cacheScope: "public"`:
the surface is fixed at compile time — six tools, four prompts, two templates, per
`mcp-surface.md`, where a seventh tool requires an ADR — so it cannot go stale
within a session, and it carries no user data. Resource *reads* are
`cacheScope: "private"` with a 5 s TTL, since they expose one caller's indexed graph
and change as the repo is re-indexed.

## Rationale

The alternative — upgrading to `rmcp` 3.x (current: 3.1.2) — is a major-version
migration of the entire server surface for a protocol-compatibility task, and it
would still not be a decision we could make blind: 3.x's own coverage of the
2026-07-28 result shapes is unverified. Writing the message layer against the
**published schema** (`schema/2026-07-28/schema.json`) instead makes conformance
directly checkable and keeps the blast radius inside one new module.

Rejecting a header/body mismatch (SEP-2243) is a security requirement, not a
formality: a load balancer may route on `Mcp-Method`/`Mcp-Name` while the server
executes the body. Letting the two disagree is precisely the confused-deputy the SEP
closes, so a mismatch is a `400`, never a best-effort answer.

## Costs, stated plainly

1. **Two message layers to maintain.** Divergence is bounded by sharing the handler
   cores, but the framing code is genuinely duplicated between `rmcp` and
   `protocol.rs` until `rmcp` models the 2026 shapes.
2. **The stateless path has no server→client channel.** No elicitation, no progress,
   no server-initiated notifications. This is inherent to SEP-2567, not a shortcut —
   but it does mean `greda_read`'s ambiguity prompt is a handshake-only feature.
3. **`resultType` is emitted as `"complete"` unconditionally.** Greda has no
   long-running/`input_required` results today; a future async tool would need this
   revisited.
4. **stdio routes per connection, not per message.** A client that mixed both
   formats down one pipe would be mis-routed. No such client exists — the formats
   are alternatives, not a menu — and HTTP (where a proxy could genuinely multiplex
   clients) *is* per request.

## Gate

The 2025-11-25 handshake test (`tests/handshake.rs`) must keep passing untouched —
it is the backward-compatibility gate, and it drives a real `rmcp` client through a
real transport. `tests/dual_format.rs` covers the 2026 format against the live
router: discover, stateless `tools/list`/`tools/call`, the SEP-2243 rejections
(mismatched `Mcp-Method`, mismatched `Mcp-Name`, missing header, unsupported
version, Base64 sentinel decoding), the SEP-2549 hints, and the absence of any
session id on a stateless response.

## Rejected alternatives

- **Upgrade to `rmcp` 3.x.** Out of proportion to the task (see Rationale); revisit
  once 3.x's 2026-07-28 conformance is measured.
- **Serve only 2026-07-28.** Breaks every deployed client today.
- **Put `ttlMs`/`cacheScope` in `_meta`** to fit `rmcp`'s existing struct. The schema
  puts them at the top level of the result; a conforming client would never see them.
- **Reimplement the whole server loop and drop `rmcp`.** Would lose elicitation and
  progress for legacy clients to solve a framing problem.
