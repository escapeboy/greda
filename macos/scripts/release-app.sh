#!/usr/bin/env bash
# Release Greda.app as an update: build → Developer ID → DMG → notarise → staple → Sparkle
# signature → appcast item. The version is the one in Cargo.toml.
#
#   macos/scripts/release-app.sh
#
#   SPARKLE_KEY_FILE   private EdDSA key (default ~/.config/greda-release/sparkle_ed25519.key)
#   NOTARY_ENV         file that sets NOTARY_KEY_FILE, NOTARY_KEY_ID and NOTARY_ISSUER
#                      (default ~/.config/svod-release/notary.env)
#   PUBLISH=1          upload the DMG to the GitHub release of this version
#
# Installed apps read appcast.xml from `main`, so the update goes out when the changed
# appcast.xml is merged, not before. Needs the logged-in GUI session, because codesign uses the
# login keychain; from another shell use release-via-gui-session.sh.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/dist"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
app="$out/Greda.app"
dmg="$out/Greda-$version.dmg"
appcast="$root/appcast.xml"
url="https://github.com/escapeboy/greda/releases/download/v$version/Greda-$version.dmg"
key_file="${SPARKLE_KEY_FILE:-$HOME/.config/greda-release/sparkle_ed25519.key}"
notary_env="${NOTARY_ENV:-$HOME/.config/svod-release/notary.env}"
die() { echo "ERROR: $*" >&2; exit 1; }

public="$(tr -d '[:space:]' < "$root/macos/sparkle-public-key.txt")"
[[ "$public" =~ ^[A-Za-z0-9+/]{43}=$ ]] || die "macos/sparkle-public-key.txt holds no EdDSA public key"
[ -r "$key_file" ] || die "no private key at $key_file"
[ -r "$notary_env" ] || die "no notary settings at $notary_env"
! grep -q "<sparkle:shortVersionString>$version<" "$appcast" || die "appcast.xml already has $version"
identity="$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)"
[ -n "$identity" ] || die "no Developer ID identity in the keychain"

MAC_SIGN_IDENTITY="$identity" SPARKLE_PUBLIC_ED_KEY="$public" "$root/macos/scripts/build-app.sh" "$out"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -volname Greda -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
codesign --force --sign "$identity" --timestamp "$dmg"

# shellcheck source=/dev/null
source "$notary_env"
xcrun notarytool submit "$dmg" --key "$NOTARY_KEY_FILE" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" --wait
xcrun stapler staple "$dmg"
spctl -a -t open --context context:primary-signature -v "$dmg"

"$root/macos/scripts/appcast-item.sh" "$dmg" "$url" "$key_file" "$appcast"

if [ "${PUBLISH:-0}" = 1 ]; then
  gh release upload "v$version" "$dmg" -R escapeboy/greda
  curl -sfIL -o /dev/null "$url" || die "$url does not answer"
  echo "Uploaded. Merge appcast.xml into main to offer the update."
else
  echo "Not published. DMG: $dmg"
fi
