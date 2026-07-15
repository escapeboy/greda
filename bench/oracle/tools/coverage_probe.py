#!/usr/bin/env python3
r"""Coverage probe — measure where the runtime oracle is BLIND (build-plan S4
reframing). This is NOT a second truth oracle: a static analyser shares the
runtime's blindness on exactly the hard dynamic sites, so it can never overrule a
runtime label. Its one job is to find call sites the runtime trace never reached
(executed code != all code) and report the coverage fraction honestly.

Method (a genuinely different lens from execution): a syntactic census of every
static-visible call site in app code — `X::method(` and `$recv->method(` — then
the fraction whose (file,line) the runtime oracle actually recorded an edge for.
A syntactic census OVER-counts (it also flags dynamic sites a real analyser would
resolve), so the reported coverage is a conservative LOWER bound — the honest
direction. Never averaged with runtime; never used to relabel.

Usage: coverage_probe.py <oracle.jsonl> <corpora-root> <out.md>   (summary→stderr)
"""
import collections
import json
import os
import re
import sys

CALL = re.compile(r"(?:::|->)(\w+)\s*\(")
# App-code roots per corpus (mirrors build_callsites discipline: no vendor/).
ROOTS = {
    "firefly-iii": ["app"],
    "laravel-framework": ["src"],
}
CORPUS_KEY = {"firefly-iii": "firefly-iii", "laravel/framework": "laravel-framework"}


def census(root, subdirs):
    """Set of (relfile, line) static call sites under app-code subdirs."""
    sites = set()
    for sub in subdirs:
        base = os.path.join(root, sub)
        for dp, _dirs, files in os.walk(base):
            if "/vendor/" in dp:
                continue
            for f in files:
                if not f.endswith(".php"):
                    continue
                full = os.path.join(dp, f)
                rel = os.path.relpath(full, root)
                try:
                    with open(full, errors="replace") as fh:
                        for i, txt in enumerate(fh, 1):
                            if CALL.search(txt):
                                sites.add((rel, i))
                except OSError:
                    continue
    return sites


def main():
    oracle_path, corpora_root, out_path = sys.argv[1:4]

    # oracle (file,line) sites per corpus dir.
    oracle_lines = collections.defaultdict(set)
    for raw in open(oracle_path):
        raw = raw.strip()
        if not raw:
            continue
        d = json.loads(raw)
        cdir = CORPUS_KEY.get(d["corpus"], d["corpus"])
        oracle_lines[cdir].add((d["file"], d["line"]))

    rows = []
    for cdir, subdirs in ROOTS.items():
        root = os.path.join(corpora_root, cdir)
        if not os.path.isdir(root):
            continue
        static_sites = census(root, subdirs)
        covered = static_sites & oracle_lines[cdir]
        total = len(static_sites)
        cov = (len(covered) / total * 100.0) if total else 0.0
        rows.append((cdir, subdirs, total, len(covered), cov))

    with open(out_path, "w") as o:
        o.write("# Runtime-oracle coverage probe (S4)\n\n")
        o.write("phpactor/scip-php would be a SECOND blind analyser (same static\n")
        o.write("blindness as intelephense) — averaging two blind analysers is not\n")
        o.write("sight. So the control is a *coverage* probe, not a truth oracle: a\n")
        o.write("syntactic census of static-visible call sites, intersected with the\n")
        o.write("(file,line) sites the runtime trace actually executed. It answers one\n")
        o.write("question — how much app code did the executed corpus reach? — and is\n")
        o.write("NEVER used to overrule a runtime label or averaged into precision.\n\n")
        o.write("A syntactic census over-counts (flags dynamic sites too), so coverage\n")
        o.write("here is a conservative LOWER bound.\n\n")
        o.write("| corpus | app roots | static call sites | runtime-covered | coverage |\n")
        o.write("|---|---|---:|---:|---:|\n")
        for cdir, subdirs, total, cov_n, cov in rows:
            o.write(f"| {cdir} | {'/'.join(subdirs)} | {total} | {cov_n} | {cov:.1f}% |\n")
        o.write("\n**Reading it:** low coverage means the test suites that generated\n")
        o.write("the oracle exercised a minority of app code — the labelled set is\n")
        o.write("drawn only from executed paths (sampling bias, disclosed). It does\n")
        o.write("NOT mean the labels are wrong; every label is a real executed edge.\n")

    sys.stderr.write("coverage probe:\n")
    for cdir, _subdirs, total, cov_n, cov in rows:
        sys.stderr.write(f"  {cdir}: {cov_n}/{total} static sites executed = {cov:.1f}%\n")


if __name__ == "__main__":
    main()
