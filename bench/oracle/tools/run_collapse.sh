#!/usr/bin/env bash
# Re-run targeted PHPUnit scopes under xdebug trace, pipe each through the
# dispatch-frame collapse parser, accumulate a curated runtime oracle. Deletes
# each (gzipped) trace immediately so disk stays bounded.
#
# Usage: run_collapse.sh <corpus-dir> <image> <corpus-label> <out.jsonl> <scope...>
set -uo pipefail
ORACLE="$(cd "$(dirname "$0")/.." && pwd)"
CORPUS_DIR="$1"; IMAGE="$2"; LABEL="$3"; OUT="$4"; shift 4
TRACES="$ORACLE/traces"; DISP="$ORACLE/dispatch-frames.json"; RW="$ORACLE/name-rewrites.json"
mkdir -p "$TRACES"
: > "$OUT"

i=0
for scope in "$@"; do
  i=$((i+1)); name="rc_$(printf '%03d' "$i")"
  echo "### $LABEL :: $scope" >&2
  docker run --rm \
    -v "$CORPUS_DIR":/app -v "$TRACES":/traces \
    "$IMAGE" \
    php -d xdebug.mode=trace -d xdebug.start_with_request=yes \
        -d xdebug.trace_format=1 -d xdebug.collect_params=3 \
        -d xdebug.output_dir=/traces -d xdebug.trace_output_name="$name" \
        vendor/bin/phpunit --no-coverage "$scope" >/dev/null 2>&1
  xt="$TRACES/$name.xt"
  [ -f "$xt.gz" ] && gunzip -f "$xt.gz"
  if [ -f "$xt" ]; then
    python3 "$ORACLE/tools/collapse_trace.py" "$xt" "$LABEL" /app "$DISP" "$RW" >> "$OUT" 2>>"$TRACES/collapse.stats"
    rm -f "$xt"
  else
    echo "  (no trace produced for $scope)" >&2
  fi
done
echo "curated edges: $(wc -l < "$OUT")" >&2
