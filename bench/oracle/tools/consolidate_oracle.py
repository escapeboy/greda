#!/usr/bin/env python3
r"""Merge per-run curated JSONL (from collapse_trace.py) into one oracle, and drop
collapsed sites that are UNSTABLE across runs.

A collapsed site (corpus,file,line) that resolves to more than one distinct
concrete target across runs is not reliable ground truth → dropped as unusable
(build-plan S4). `direct` and `immediate` edges are deduped and kept.

Usage: consolidate_oracle.py <out.jsonl> <in1.jsonl> [in2.jsonl ...]  (stats→stderr)
"""
import collections
import json
import sys


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    out_path, ins = args[0], args[1:]
    direct, immediate = set(), set()
    # (corpus,file,line) -> {target: via}
    site_targets = collections.defaultdict(dict)

    for p in ins:
        for line in open(p, errors="replace"):
            line = line.strip()
            if not line:
                continue
            d = json.loads(line)
            k = d["kind"]
            if k == "direct":
                direct.add((d["corpus"], d["caller_fqn"], d["callee_fqn"], d["file"], d["line"]))
            elif k == "immediate":
                immediate.add((d["corpus"], d["caller_fqn"], d["callee_fqn"], d["file"], d["line"], d["via"]))
            elif k == "collapsed":
                site = (d["corpus"], d["file"], d["line"])
                site_targets[site][d["callee_fqn"]] = d["via"]

    stable, unstable = [], 0
    for (corpus, file, line), targets in site_targets.items():
        if len(targets) == 1:
            tgt, via = next(iter(targets.items()))
            stable.append((corpus, tgt, file, line, via))
        else:
            unstable += 1  # >1 distinct concrete target across runs → drop

    with open(out_path, "w") as o:
        for corpus, c, e, file, line in sorted(direct):
            o.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": file,
                               "line": line, "corpus": corpus, "kind": "direct"}, ensure_ascii=False) + "\n")
        for corpus, c, e, file, line, via in sorted(immediate):
            o.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": file, "line": line,
                               "corpus": corpus, "kind": "immediate", "via": via}, ensure_ascii=False) + "\n")
        for corpus, tgt, file, line, via in sorted(stable):
            o.write(json.dumps({"callee_fqn": tgt, "file": file, "line": line,
                               "corpus": corpus, "kind": "collapsed", "via": via}, ensure_ascii=False) + "\n")

    # dropped_unusable is a build-time count summed from each run's stderr (a
    # dispatch site whose concrete target could not be found within max_chain).
    # It is passed in via --dropped=N so the referee owns the number; NEVER
    # conflated with a miss (build-plan S4).
    dropped = 0
    for a in sys.argv:
        if a.startswith("--dropped="):
            dropped = int(a.split("=", 1)[1])

    stats = {
        "direct": len(direct),
        "immediate": len(immediate),
        "collapsed_stable": len(stable),
        "unstable_dropped": unstable,
        "dropped_unusable": dropped,
    }
    import os
    stats_path = os.path.join(os.path.dirname(os.path.abspath(out_path)), "oracle-stats.json")
    with open(stats_path, "w") as sf:
        json.dump(stats, sf, indent=2)

    sys.stderr.write(
        f"consolidated: direct={len(direct)} immediate={len(immediate)} "
        f"collapsed_stable={len(stable)} unstable_dropped={unstable} "
        f"dropped_unusable={dropped} -> {stats_path}\n")


if __name__ == "__main__":
    main()
