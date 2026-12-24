#!/usr/bin/env bash
# Build .deb and .rpm from the static Linux binaries in a dist directory.
# Usage: packaging/linux-packages.sh <dist-dir>   (needs nfpm)
set -euo pipefail

dist="$1"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
export VERSION
for pair in amd64:x86_64 arm64:aarch64; do
  export ARCH="${pair%%:*}"
  export BINARY="$dist/greda-${pair##*:}-unknown-linux-musl"
  for format in deb rpm; do
    nfpm package --config packaging/nfpm.yaml --packager "$format" --target "$dist/"
  done
done
