#!/usr/bin/env bash
# S8 Core Spotlight gate evidence.
#
# Proves the build-plan S8 gate — "⌘Space finds a symbol from a repo that is NOT
# open" — headlessly: index two repos into Core Spotlight, then, from a fresh
# process with NO repo open, query a symbol that exists in only one of them and
# assert the correct repo's item is returned.
#
# Emits bench/results/s8-spotlight.json. Requires the Swift package to be built.
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"        # macos/
ROOT="$(cd "$HERE/.." && pwd)"                   # repo root
BIN="$HERE/.build/debug/greda-spotlight"
CORPORA="${GREDA_CORPORA:-/Users/katsarov/htdocs/greda-corpora-s5}"
OUT="$ROOT/bench/results/s8-spotlight.json"

REPO_A="$CORPORA/koel-app";       PROJ_A="koel"
REPO_B="$CORPORA/akaunting-app";  PROJ_B="akaunting"
# A symbol that exists in B (akaunting) and NOT in A (koel):
NEEDLE="EnableCommand"
EXPECT_DOMAIN="greda.symbol.$PROJ_B"

[ -x "$BIN" ] || { echo "build first: (cd $HERE && swift build)"; exit 2; }

# Clean slate, then index both repos.
"$BIN" purge --all >/dev/null 2>&1 || true
A_COUNT=$("$BIN" index "$REPO_A" --project "$PROJ_A" | grep -oE '[0-9]+' | head -1)
B_COUNT=$("$BIN" index "$REPO_B" --project "$PROJ_B" | grep -oE '[0-9]+' | head -1)

# Cross-repo query from a fresh process — neither repo is "open".
HITS_JSON="$("$BIN" query "$NEEDLE" --json)"
TOP_DOMAIN="$(echo "$HITS_JSON" | /usr/bin/python3 -c 'import sys,json;d=json.load(sys.stdin);print(d[0]["domain"] if d else "")')"
TOP_TITLE="$(echo "$HITS_JSON" | /usr/bin/python3 -c 'import sys,json;d=json.load(sys.stdin);print(d[0]["title"] if d else "")')"
HIT_COUNT="$(echo "$HITS_JSON" | /usr/bin/python3 -c 'import sys,json;print(len(json.load(sys.stdin)))')"

# Confirm the needle is absent from the OTHER project's db (so the match can only
# have come from the unopened repo it belongs to).
IN_A=$(/usr/bin/sqlite3 "file:$REPO_A/.greda/$PROJ_A.db?mode=ro&immutable=1" \
    "SELECT count(*) FROM nodes WHERE qname LIKE '%$NEEDLE%';")

PASS=false
if [ "$TOP_DOMAIN" = "$EXPECT_DOMAIN" ] && [ "$IN_A" = "0" ] && [ "$HIT_COUNT" -gt 0 ]; then
    PASS=true
fi

/usr/bin/python3 - "$OUT" "$PASS" "$PROJ_A" "$A_COUNT" "$PROJ_B" "$B_COUNT" \
    "$NEEDLE" "$TOP_DOMAIN" "$TOP_TITLE" "$HIT_COUNT" "$IN_A" "$EXPECT_DOMAIN" <<'PY'
import json, sys, datetime
(out, pass_, pa, ac, pb, bc, needle, td, tt, hc, in_a, expect) = sys.argv[1:13]
doc = {
  "capability": "core-spotlight-cross-repo-symbol-search",
  "gate": "build-plan S8: ⌘Space finds a symbol from a repo that is NOT open",
  "passed": pass_ == "true",
  "index_name": "greda-symbols",
  "indexed_projects": [
    {"project": pa, "symbols_indexed": int(ac)},
    {"project": pb, "symbols_indexed": int(bc)},
  ],
  "query": {
    "needle": needle,
    "hit_count": int(hc),
    "top_domain": td,
    "top_title": tt,
    "expected_domain": expect,
  },
  "not_open_proof": {
    "querying_process": "fresh `greda-spotlight query` — no editor, window, or repo open",
    "needle_present_in_other_project_db": int(in_a),
    "reasoning": "the needle occurs 0x in the koel db, so the returned item can only originate from the unopened akaunting repo's persistent Core Spotlight index",
  },
  "api": "CoreSpotlight CSSearchableIndex(name:) + CSSearchQuery(queryString:queryContext:)",
  "generated_utc": datetime.datetime.utcnow().isoformat() + "Z",
}
with open(out, "w") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
print(json.dumps(doc, indent=2))
PY

echo "--- wrote $OUT (passed=$PASS) ---"
$PASS || { echo "SPOTLIGHT GATE FAILED"; exit 1; }
