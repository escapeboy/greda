#!/usr/bin/env bash
# Feed each goto_definition request to `phpactor rpc` inside one long-lived
# container. Emits EXACTLY one output line per request (collapsing multi-line
# JSON, tolerating crashes) so responses stay index-aligned with the meta file.
#
# Usage: run_phpactor.sh <image> <corpus_dir> <requests.jsonl> <responses.jsonl>
set -u
IMAGE="$1"; CORPUS_DIR="$2"; REQ="$3"; RESP="$4"
TOOLS=/Users/katsarov/htdocs/greda/bench/oracle/tools
cp "$REQ" "$TOOLS/_phpactor_req.jsonl"
docker run --rm \
  -v "$CORPUS_DIR":/app \
  -v "$TOOLS":/t \
  "$IMAGE" bash -c '
    while IFS= read -r line; do
      printf "%s" "$line" | php /t/phpactor.phar rpc --working-dir=/app 2>/dev/null | tr -d "\n"
      printf "\n"
    done < /t/_phpactor_req.jsonl
  ' > "$RESP"
rm -f "$TOOLS/_phpactor_req.jsonl"
echo "phpactor responses: $(wc -l < "$RESP") lines"
