#!/usr/bin/env bash
# Build Greda.app: the SwiftUI client with the engine inside it, so a user needs
# no terminal. Signed with $MAC_SIGN_IDENTITY, or ad hoc (runs on this Mac only)
# without it. Notarisation is sign-notarize.sh's job.
#
# Usage: macos/scripts/build-app.sh [out-dir]   (default: dist)
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/dist}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
identity="${MAC_SIGN_IDENTITY:--}"
app="$out/Greda.app"

(cd "$root" && cargo build --release --locked -p greda-cli --features ort,remote-encoder)
swift build -c release --package-path "$root/greda-ui-macos"
ui="$(swift build -c release --package-path "$root/greda-ui-macos" --show-bin-path)/greda-ui-macos"
engine="${CARGO_TARGET_DIR:-$root/target}/release/greda"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$ui" "$engine" "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>greda-ui-macos</string>
    <key>CFBundleIdentifier</key><string>net.karlovo.greda</string>
    <key>CFBundleName</key><string>Greda</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

sign=(codesign --force --options runtime --sign "$identity")
[ "$identity" = "-" ] || sign+=(--timestamp)
"${sign[@]}" --entitlements "$root/macos/greda.entitlements" "$app/Contents/MacOS/greda"
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"
echo "$app"
