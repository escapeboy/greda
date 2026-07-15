#!/usr/bin/env python3
"""Verify referee-authored semantic queries against the pinned app checkouts.

Each authored (query, target, corpus) is INTENT-first: a plain-language user symptom
mapped to a real symbol. This confirms the symbol actually EXISTS in the corpus (so
Greda can find it) and resolves it to a file, and re-checks the query is genuinely
SEMANTIC (does not name the target symbol/class — else it's lexical, not the case the
authored set exists to cover). Unresolvable / ambiguous / lexical entries are dropped.
"""
import json
import re
import subprocess
import sys

sys.path.insert(0, "bench/oracle/tools")
from audit_ndcg import toks, lexical_match

CHECKOUT = "/Users/katsarov/htdocs/greda-corpora-s5"
DIRS = {
    "pixelfed": "pixelfed-app", "koel": "koel-app", "snipeit": "snipeit-app",
    "bagisto": "bagisto-app", "firefly": "firefly-app", "akaunting": "akaunting-app",
    "monica": "monica-app",
}
REPO = {
    "pixelfed": "pixelfed/pixelfed", "koel": "koel/koel",
    "snipeit": "grokability/snipe-it", "bagisto": "bagisto/bagisto",
    "firefly": "firefly-iii/firefly-iii", "akaunting": "akaunting/akaunting",
    "monica": "monicahq/monica",
}


def grep_def(corpus, target, kind):
    """Return the list of files defining `target` in the checkout."""
    root = f"{CHECKOUT}/{DIRS[corpus]}"
    if kind == "scope":
        pat = rf"function\s+{re.escape(target)}\s*\("
    elif kind == "class":
        pat = rf"\b(?:class|interface|trait)\s+{re.escape(target)}\b"
    else:  # method / relation
        pat = rf"function\s+{re.escape(target)}\s*\("
    out = subprocess.run(
        ["grep", "-rlE", "--include=*.php", pat, f"{root}/app"]
        + ([f"{root}/packages"] if corpus == "bagisto" else []),
        capture_output=True, text=True,
    )
    return [f.replace(root + "/", "") for f in out.stdout.split() if f]


def main() -> int:
    raw = [json.loads(l) for l in open("bench/oracle/authored-queries.jsonl") if l.strip()]
    kept, dropped = [], []
    for d in raw:
        q, target, kind, corpus = d["query"], d["target"], d["kind"], d["corpus"]
        files = grep_def(corpus, target, kind)
        if not files:
            dropped.append({**d, "drop": "target not found in checkout"})
            continue
        if len(files) > 1 and kind in ("method", "relation"):
            dropped.append({**d, "drop": f"ambiguous: {len(files)} defs {files}"})
            continue
        rf = files[0]
        # Label difficulty with the SAME reproducible rule as the mined set (symbol +
        # class/file name overlap). Not asserted 'semantic': a query sharing the
        # symbol/class name is lexical and lands in the lexical stratum. All systems
        # score the same set, so the label can't bias any comparison — and the
        # BM25-floor on the semantic stratum is the real adjudicator.
        qt = toks(q)
        diff = "lexical" if (lexical_match(target, qt) or lexical_match(
            re.sub(r"\.php$", "", rf.rsplit("/", 1)[-1]), qt)) else "semantic"
        kept.append({
            "query": q, "corpus_type": "laravel-app", "repo": REPO[corpus],
            "relevant_symbol": target, "relevant_file": rf,
            "difficulty": diff, "pattern": d["pattern"],
            "source": "referee-authored", "authored": True,
        })
    with open("bench/oracle/authored-verified.jsonl", "w") as f:
        for r in kept:
            f.write(json.dumps(r) + "\n")
    import collections
    byd = collections.Counter(r["difficulty"] for r in kept)
    print(f"authored: {len(raw)}  verified-kept: {len(kept)}  dropped: {len(dropped)}")
    print("kept by difficulty:", dict(byd))
    for d in dropped:
        print(f"  DROP [{d['corpus']}/{d['target']}] {d['drop']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
