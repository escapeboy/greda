#!/usr/bin/env bash
# Build Greda.app: the SwiftUI client with the engine inside it, so a user needs
# no terminal. Signed with $MAC_SIGN_IDENTITY, or ad hoc (runs on this Mac only)
# without it. Notarisation is sign-notarize.sh's job.
#
# The app updates itself (Sparkle) only when it carries the public key: from
# $SPARKLE_PUBLIC_ED_KEY, which release-app.sh sets. Without it the updater is off.
#
# Usage: macos/scripts/build-app.sh [out-dir]   (default: dist)
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/dist}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
identity="${MAC_SIGN_IDENTITY:--}"
key="${SPARKLE_PUBLIC_ED_KEY:-}"
feed="${GREDA_FEED_URL:-https://raw.githubusercontent.com/escapeboy/greda/main/appcast.xml}"
IFS=. read -r major minor patch <<< "$version"
# Sparkle compares this number, so it has to grow with every release.
[[ "$minor" -lt 100 && "$patch" -lt 100 ]] || { echo "ERROR: no build number for $version" >&2; exit 1; }
build=$((major * 10000 + minor * 100 + patch))
app="$out/Greda.app"

(cd "$root" && cargo build --release --locked -p greda-cli --features ort,remote-encoder)
swift build -c release --package-path "$root/greda-ui-macos"
products="$(swift build -c release --package-path "$root/greda-ui-macos" --show-bin-path)"
engine="${CARGO_TARGET_DIR:-$root/target}/release/greda"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp "$root/macos/Greda.icns" "$app/Contents/Resources/"
cp "$products/greda-ui-macos" "$engine" "$app/Contents/MacOS/"
cp -R "$products/Sparkle.framework" "$app/Contents/Frameworks/"
install_name_tool -add_rpath "@executable_path/../Frameworks" "$app/Contents/MacOS/greda-ui-macos"
updates=""
[ -z "$key" ] || updates="    <key>SUFeedURL</key><string>$feed</string>
    <key>SUPublicEDKey</key><string>$key</string>
    <key>SUEnableAutomaticChecks</key><true/>
    <key>SUScheduledCheckInterval</key><integer>14400</integer>
    <key>SUAutomaticallyUpdate</key><true/>"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>greda-ui-macos</string>
    <key>CFBundleIconFile</key><string>Greda</string>
    <key>CFBundleIdentifier</key><string>net.karlovo.greda</string>
    <key>CFBundleName</key><string>Greda</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
$updates
</dict>
</plist>
PLIST

# An ad hoc signature has no team, and the hardened runtime then refuses to load Sparkle.
sign=(codesign --force --sign "$identity")
[ "$identity" = "-" ] || sign+=(--options runtime --timestamp)
sparkle="$app/Contents/Frameworks/Sparkle.framework"
for part in XPCServices/Downloader.xpc XPCServices/Installer.xpc Autoupdate Updater.app; do
  "${sign[@]}" --preserve-metadata=entitlements "$sparkle/Versions/B/$part"
done
"${sign[@]}" "$sparkle"
"${sign[@]}" --entitlements "$root/macos/greda.entitlements" "$app/Contents/MacOS/greda"
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"
echo "$app"
