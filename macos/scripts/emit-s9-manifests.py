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
has_provenance: the SLSA attestation in <dist-dir> (`*.intoto.jsonl`, written by the
                `slsa` job) names this artifact with the SHA-256 it has here.
                Whether its signature is genuine is for `slsa-verifier`, which the
                release workflow runs first.

Usage: emit-s9-manifests.py <dist-dir> <results-dir>
"""
import base64
import hashlib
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


def attested(dist: Path) -> set[tuple[str, str]]:
    """(name, sha256) of every subject the attestations in `dist` cover."""
    subjects = set()
    for path in dist.glob("*.intoto.jsonl"):
        for line in path.read_text().splitlines():
            if not line.strip():
                continue
            doc = json.loads(line)
            envelope = doc.get("dsseEnvelope", doc)
            statement = json.loads(base64.b64decode(envelope["payload"]))
            for s in statement["subject"]:
                subjects.add((s["name"], s["digest"]["sha256"]))
    return subjects


def main() -> None:
    dist = Path(sys.argv[1])
    out = Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)

    artifacts = sorted(
        p for p in dist.iterdir()
        if p.is_file() and not p.name.endswith((".sha256", ".sig", ".pem", ".jsonl"))
    )

    built = []
    for t in TARGETS:
        if any(re.search(re.escape(t), p.name) for p in artifacts):
            built.append(t)

    (out / "s9-cross-build.json").write_text(
        json.dumps({"targets": built}, indent=2) + "\n"
    )

    subjects = attested(dist)
    rows = []
    for p in artifacts:
        rows.append({
            "name": p.name,
            "has_checksum": (dist / f"{p.name}.sha256").exists(),
            "has_signature": (dist / f"{p.name}.sig").exists(),
            "has_provenance": (p.name, hashlib.sha256(p.read_bytes()).hexdigest())
            in subjects,
        })
    (out / "s9-artifacts.json").write_text(json.dumps(rows, indent=2) + "\n")

    print(f"cross-build targets: {built}")
    print(f"artifacts: {[r['name'] for r in rows]}")


if __name__ == "__main__":
    main()
