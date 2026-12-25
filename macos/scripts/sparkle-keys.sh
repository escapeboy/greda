#!/usr/bin/env bash
# Create the key pair that signs app updates, once. The private key goes to
# $SPARKLE_KEY_FILE (default ~/.config/greda-release/sparkle_ed25519.key), the public one to
# macos/sparkle-public-key.txt. Keep a copy of the private key in the password manager: an
# installed app accepts updates from this key only.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
key_file="${SPARKLE_KEY_FILE:-$HOME/.config/greda-release/sparkle_ed25519.key}"
pinned="$root/macos/sparkle-public-key.txt"
# A second key would sign updates that installed apps refuse.
[ ! -e "$pinned" ] || { echo "ERROR: the key exists already ($pinned); restore its private part to $key_file from the password manager" >&2; exit 1; }
[ ! -e "$key_file" ] || { echo "ERROR: $key_file exists already" >&2; exit 1; }
umask 077
mkdir -p "$(dirname "$key_file")"
public="$(swift - "$key_file" <<'SWIFT'
import CryptoKit
import Foundation
let key = Curve25519.Signing.PrivateKey()
let file = CommandLine.arguments[1]
try key.rawRepresentation.base64EncodedString().write(toFile: file, atomically: true, encoding: .utf8)
try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file)
print(key.publicKey.rawRepresentation.base64EncodedString())
SWIFT
)"
umask 022
echo "$public" > "$pinned"
echo "public key: $public"
