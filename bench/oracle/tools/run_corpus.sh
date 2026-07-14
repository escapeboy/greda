#!/usr/bin/env bash
# Drive a corpus test suite under xdebug function-tracing, one scope at a time,
# parsing + deleting each trace so disk stays bounded.
#
# Usage: run_corpus.sh <image> <corpus_dir> <corpus_label> <out.jsonl> <stats.txt> <scope...>
set -u
IMAGE="$1"; CORPUS_DIR="$2"; LABEL="$3"; OUT="$4"; STATS="$5"; shift 5
SCOPES=("$@")

ORACLE=/Users/katsarov/htdocs/greda/bench/oracle
TRACES="$ORACLE/traces"
PARSE="$ORACLE/tools/parse_trace.py"
mkdir -p "$TRACES"
: > "$OUT.parts"   # raw (pre-global-dedup) accumulator
: > "$STATS"

i=0
for scope in "${SCOPES[@]}"; do
  i=$((i+1))
  name="tr_$(printf '%03d' "$i")"
  echo "### scope: $scope" | tee -a "$STATS"
  # run phpunit for this scope under trace; capture the PHPUnit result line
  docker run --rm \
    -v "$CORPUS_DIR":/app \
    -v "$TRACES":/traces \
    "$IMAGE" \
    php -d xdebug.mode=trace -d xdebug.start_with_request=yes -d xdebug.trace_format=1 \
        -d xdebug.collect_return=0 -d xdebug.collect_params=0 -d xdebug.use_compression=0 \
        -d xdebug.output_dir=/traces -d xdebug.trace_output_name="$name" \
        -d memory_limit=-1 \
        vendor/bin/phpunit --no-coverage --do-not-cache-result "$scope" \
    > "$TRACES/$name.log" 2>&1
  # PHPUnit summary lines (tests/assertions or failures)
  grep -E "^(OK|OK, but|FAILURES|ERRORS|Tests:|Time:|No tests)" "$TRACES/$name.log" \
    | sed 's/\x1b\[[0-9;]*m//g' | sed 's/^/    /' | tee -a "$STATS"
  if [ -f "$TRACES/$name.xt" ]; then
    sz=$(du -h "$TRACES/$name.xt" | cut -f1)
    echo "    trace_size: $sz" | tee -a "$STATS"
    python3 "$PARSE" "$TRACES/$name.xt" "$LABEL" "/app" >> "$OUT.parts" 2>>"$STATS"
    rm -f "$TRACES/$name.xt"
  else
    echo "    NO TRACE PRODUCED" | tee -a "$STATS"
  fi
  rm -f "$TRACES/$name.log"
done

# global dedup across all scopes
python3 - "$OUT.parts" "$OUT" <<'PY'
import json, sys
src, dst = sys.argv[1], sys.argv[2]
seen = {}
for line in open(src):
    line = line.strip()
    if not line:
        continue
    o = json.loads(line)
    k = (o["caller_fqn"], o["callee_fqn"], o["file"], o["line"])
    seen[k] = o
with open(dst, "w") as f:
    for o in seen.values():
        f.write(json.dumps(o, ensure_ascii=False) + "\n")
print(f"GLOBAL dedup -> {len(seen)} unique edges", file=sys.stderr)
PY
rm -f "$OUT.parts"
echo "=== DONE $LABEL ===" | tee -a "$STATS"
