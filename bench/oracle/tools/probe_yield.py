#!/usr/bin/env python3
"""Second probe: size the REAL labelless-mine yield for live Laravel-app candidates.

App repos label the ISSUE, not the fixing PR — so bug-labelled-PR counts (probe 1)
undercount. The miner's labelless mode keeps merged PRs whose TITLE is bug-language
(POS_TITLE) with a small production diff. This measures that surface directly:
  - merged PRs (any) per window  -> is the repo actively merging (alive?)
  - merged PRs with 'fix' in title -> upper bound on labelless bug-fix yield
across candidate pin windows, so the referee can pick a pin with a live post-window.

Usage: probe_yield.py owner/repo [owner/repo ...]
"""
import json
import subprocess
import sys
from urllib.parse import quote


def gh(path):
    out = subprocess.run(["gh", "api", path], capture_output=True, text=True, timeout=25)
    if out.returncode != 0:
        return None, out.stderr.strip()
    try:
        return json.loads(out.stdout), None
    except json.JSONDecodeError:
        return None, "json-decode"


def count(qual):
    res, err = gh(f"/search/issues?q={quote(qual)}&per_page=1")
    if res is None:
        return f"ERR({(err or '')[:30]})"
    return res.get("total_count")


WINDOWS = ["2025-06-01", "2025-09-01", "2025-12-01"]


def main() -> int:
    for repo in sys.argv[1:]:
        print(f"\n=== {repo} ===", flush=True)
        for w in WINDOWS:
            allc = count(f"repo:{repo} is:pr is:merged merged:>{w}")
            fixc = count(f"repo:{repo} is:pr is:merged in:title fix merged:>{w}")
            print(f"  since {w}:  merged(any)={allc}   merged+'fix'-in-title={fixc}",
                  flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
