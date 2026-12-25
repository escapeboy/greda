#!/usr/bin/env bash
# Sign a DMG for Sparkle and put it first in the appcast.
#
# Usage: appcast-item.sh <dmg> <download-url> <private-key-file> <appcast.xml>
set -euo pipefail

dmg="$1" url="$2" key_file="$3" appcast="$4"
root="$(cd "$(dirname "$0")/../.." && pwd)"
bin="$root/greda-ui-macos/.build/artifacts/sparkle/Sparkle/bin"
mount="$(mktemp -d)"
hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$mount" >/dev/null
info="$mount/Greda.app/Contents/Info.plist"
read_info() { /usr/libexec/PlistBuddy -c "Print :$1" "$info"; }
version="$(read_info CFBundleShortVersionString)"
build="$(read_info CFBundleVersion)"
system="$(read_info LSMinimumSystemVersion)"
public="$(read_info SUPublicEDKey)"
hdiutil detach "$mount" >/dev/null

signature="$("$bin/sign_update" --ed-key-file "$key_file" -p "$dmg")"
# The app accepts an update only from the key it carries. Another key here would leave every
# installed copy without updates.
swift - "$public" "$signature" "$dmg" <<'SWIFT'
import CryptoKit
import Foundation
let a = CommandLine.arguments
let key = try Curve25519.Signing.PublicKey(rawRepresentation: Data(base64Encoded: a[1])!)
let ok = key.isValidSignature(Data(base64Encoded: a[2])!, for: try Data(contentsOf: URL(fileURLWithPath: a[3])))
if !ok { print("ERROR: the private key does not match the app's SUPublicEDKey") }
exit(ok ? 0 : 1)
SWIFT

item="    <item>
      <title>Greda $version</title>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>$system</sparkle:minimumSystemVersion>
      <pubDate>$(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S +0000')</pubDate>
      <enclosure url=\"$url\" sparkle:edSignature=\"$signature\" length=\"$(stat -f%z "$dmg")\" type=\"application/octet-stream\" />
    </item>"
ITEM="$item" awk '
  !done && (/<item>/ || /<\/channel>/) { print ENVIRON["ITEM"]; done = 1 }
  { print }
' "$appcast" > "$appcast.tmp"
mv "$appcast.tmp" "$appcast"
xmllint --noout "$appcast"
echo "appcast: Greda $version ($build)"
