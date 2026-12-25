#!/usr/bin/env bash
# Run release-app.sh in the logged-in user's GUI session and wait for it. A shell over ssh cannot
# reach the login keychain, so codesign fails there; a Terminal window can.
#
#   [PUBLISH=1] macos/scripts/release-via-gui-session.sh
set -euo pipefail

scripts="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
{
  echo '#!/bin/bash'
  for var in PATH PUBLISH SPARKLE_KEY_FILE NOTARY_ENV CARGO_TARGET_DIR; do
    [ -z "${!var:-}" ] || printf 'export %s=%q\n' "$var" "${!var}"
  done
  printf '%q > %q 2>&1\n' "$scripts/release-app.sh" "$work/log"
  printf 'echo $? > %q\n' "$work/status"
} > "$work/release.command"
chmod 700 "$work/release.command"
open -a Terminal "$work/release.command"
echo "log: $work/log"
for _ in $(seq 1 720); do [ -s "$work/status" ] && break; sleep 5; done
[ -s "$work/status" ] || { echo "ERROR: no result after an hour" >&2; exit 1; }
tail -n 25 "$work/log"
exit "$(cat "$work/status")"
