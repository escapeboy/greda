#!/usr/bin/env bash
# Developer-ID sign → notarise → staple one macOS binary (build-plan S9).
#
# Secrets-gated: the release workflow only calls this when MAC_CERT_P12 is set, so
# a fork / a run without Apple credentials degrades honestly (unsigned artifact,
# no fake). Locally, the same flow works against the Developer-ID identity already
# in your keychain — see docs/status/s9.md for the one-liner.
#
# Usage: sign-notarize.sh <path-to-binary>
set -euo pipefail

BIN="$1"
IDENTITY="${MAC_SIGN_IDENTITY:?MAC_SIGN_IDENTITY (e.g. 'Developer ID Application: … (TEAMID)') required}"
ENTITLEMENTS="$(dirname "$0")/../greda.entitlements"

# --- import the signing cert into an ephemeral keychain (CI) -----------------
if [[ -n "${MAC_CERT_P12:-}" ]]; then
  KEYCHAIN="$RUNNER_TEMP/greda-signing.keychain-db"
  KP="$(openssl rand -hex 20)"
  security create-keychain -p "$KP" "$KEYCHAIN"
  security set-keychain-settings -lut 21600 "$KEYCHAIN"
  security unlock-keychain -p "$KP" "$KEYCHAIN"
  echo "$MAC_CERT_P12" | base64 --decode > "$RUNNER_TEMP/cert.p12"
  security import "$RUNNER_TEMP/cert.p12" -k "$KEYCHAIN" \
    -P "${MAC_CERT_PASSWORD:-}" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple: -k "$KP" "$KEYCHAIN" >/dev/null
  security list-keychains -d user -s "$KEYCHAIN" $(security list-keychains -d user | tr -d '"')
  rm -f "$RUNNER_TEMP/cert.p12"
fi

# --- sign with hardened runtime + a secure timestamp -------------------------
codesign --force --options runtime --timestamp \
  --entitlements "$ENTITLEMENTS" \
  --sign "$IDENTITY" "$BIN"
codesign --verify --strict --verbose=2 "$BIN"

# --- notarise (App Store Connect API key) + staple ---------------------------
if [[ -n "${NOTARY_KEY:-}" ]]; then
  echo "$NOTARY_KEY" | base64 --decode > "$RUNNER_TEMP/notary.p8"
  ZIP="${BIN}.zip"
  /usr/bin/ditto -c -k --keepParent "$BIN" "$ZIP"
  xcrun notarytool submit "$ZIP" \
    --key "$RUNNER_TEMP/notary.p8" \
    --key-id "${NOTARY_KEY_ID:?}" \
    --issuer "${NOTARY_ISSUER:?}" \
    --wait
  # A bare Mach-O can't be stapled, but a .app/.dmg/.pkg can — staple the wrapper
  # in the packaging step. Here we staple only if the target is a bundle.
  if [[ -d "$BIN" || "$BIN" == *.dmg || "$BIN" == *.pkg ]]; then
    xcrun stapler staple "$BIN"
  fi
  rm -f "$RUNNER_TEMP/notary.p8" "$ZIP"
  echo "notarised: $BIN"
else
  echo "NOTARY_KEY unset — signed only, not notarised (honest: no fake staple)."
fi
