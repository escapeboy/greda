#!/usr/bin/env python3
"""Probe candidate Laravel APP-CODE repos for ALIVE bug-PR windows before pinning.

Monica died because its post-pin window was empty. This checks the window FIRST:
for each repo it discovers the best bug label (core API, cheap) and counts merged
bug PRs in two recent windows (search API, rate-limited 30/min) so the referee can
pick a pin whose post-pin window is genuinely alive. Output is advisory — the
referee picks pins. Rate-aware: ~2 search calls/repo, well under 30/min.

Usage: probe_trackers.py > probe.txt
"""
import json
import subprocess
import sys
from urllib.parse import quote


def gh(path, *args):
    out = subprocess.run(["gh", "api", path, *args], capture_output=True,
                         text=True, timeout=25)
    if out.returncode != 0:
        return None, out.stderr.strip()
    try:
        return json.loads(out.stdout), None
    except json.JSONDecodeError:
        return None, "json-decode"


def count(repo, label, since):
    # Build the raw search qualifier string, then percent-encode the whole q value
    # (emoji/space labels break an un-encoded URL — the pixelfed hang).
    lbl = f' label:"{label}"' if label else ""
    q = f"repo:{repo} is:pr is:merged{lbl} merged:>{since}"
    res, err = gh(f"/search/issues?q={quote(q)}&per_page=1")
    if res is None:
        return f"ERR({(err or '')[:40]})"
    return res.get("total_count")


REPOS = [
    "cachethq/cachet",
    "pixelfed/pixelfed",
    "koel/koel",
    "snipe/snipe-it",
    "akaunting/akaunting",
    "monicahq/monica",
    "firefly-iii/firefly-iii",
]
# preference order for "the bug label" — first present wins
BUG_PREF = ("bug", "type: bug", "type:bug", "kind/bug", "🐛 bug", "confirmed-bug",
            "confirmed bug", "Bug", "needs-moar-debug")
WINDOWS = ["2025-09-01", "2026-01-01"]


def main() -> int:
    for repo in REPOS:
        labels, err = gh(f"/repos/{repo}/labels?per_page=100")
        if labels is None:
            print(f"{repo}: LABELS ERR {err}", flush=True)
            continue
        names = {l["name"] for l in labels}
        bug_label = next((b for b in BUG_PREF if b in names), None)
        if bug_label is None:
            bug_label = next((n for n in sorted(names) if "bug" in n.lower()), None)
        other_bugish = sorted(n for n in names if "bug" in n.lower() and n != bug_label)
        print(f"\n=== {repo} ===", flush=True)
        print(f"  bug_label={bug_label!r}  other_bugish={other_bugish}", flush=True)
        for w in WINDOWS:
            print(f"  merged '{bug_label}' since {w}: {count(repo, bug_label, w)}",
                  flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
