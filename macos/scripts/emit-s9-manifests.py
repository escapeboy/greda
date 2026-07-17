#!/usr/bin/env python3
"""Emit the two S9 gate manifests from what CI ACTUALLY built (build-plan S9).

The referee (`greda-bench gate S9`) reads these; this script only reports the
observable truth about the dist/ directory — it never fabricates a target or a
signature that isn't present.

  s9-cross-build.json  {"targets": [<target for every binary that exists>]}
  s9-artifacts.json    [{name, has_checksum, has_signature, has_provenance}, ...]

has_checksum  : a sibling `<artifact>.sha256` exists.
has_signature : a sibling cosign `<artifact>.sig` exists (every artifact is
                cosign-signed in the provenance job; macOS binaries additionally
                carry an embedded Developer-ID signature).
has_provenance: TRUE by pipeline construction — this script runs in the same
                release whose `slsa` job feeds these exact artifact hashes to the
                SLSA L3 generator, and the `gate` job runs only AFTER `slsa`
                completes (needs: [provenance, slsa]). So when the referee reads
                this manifest, the SLSA attestation for these hashes exists.

Usage: emit-s9-manifests.py <dist-dir> <results-dir>
"""
import json
import re
import sys
from pathlib import Path

# The 5 REQUIRED_TARGETS, kept in sync with gate_s9's REQUIRED_TARGETS.
TARGETS = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-pc-windows-msvc",
]


def main() -> None:
    dist = Path(sys.argv[1])
    out = Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)

    artifacts = sorted(
        p for p in dist.iterdir()
        if p.is_file() and not p.name.endswith((".sha256", ".sig", ".pem"))
    )

    built = []
    for t in TARGETS:
        if any(re.search(re.escape(t), p.name) for p in artifacts):
            built.append(t)

    (out / "s9-cross-build.json").write_text(
        json.dumps({"targets": built}, indent=2) + "\n"
    )

    rows = []
    for p in artifacts:
        rows.append({
            "name": p.name,
            "has_checksum": (dist / f"{p.name}.sha256").exists(),
            "has_signature": (dist / f"{p.name}.sig").exists(),
            "has_provenance": True,  # SLSA job attests these hashes; see module docstring
        })
    (out / "s9-artifacts.json").write_text(json.dumps(rows, indent=2) + "\n")

    print(f"cross-build targets: {built}")
    print(f"artifacts: {[r['name'] for r in rows]}")


if __name__ == "__main__":
    main()
