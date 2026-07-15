#!/usr/bin/env python3
r"""Score UPSTREAM (codebase-memory-mcp, Hybrid-LSP) on the IDENTICAL 200-site
set, for the S4 comparison. The referee owns this scoring (never delegated).

Fairness: upstream's node ids are dotted project paths, and PHP namespace != file
directory for some classes (e.g. Illuminate\Support\Arr lives in Collections/),
so reconstructing a full FQN from upstream's path is lossy and would unfairly
penalise upstream. The fair, disclosed metric is CLASS-BASENAME::method identity,
applied identically to BOTH engines. At a call site labelled `Class::method`, an
engine is CORRECT iff it resolves to a target whose (class-basename, method)
equals the concrete target's; WRONG iff it resolves elsewhere; unresolved iff it
emits no edge for that call.

Writes bench/results/s4-upstream.json in the referee's FQN-compare format by
ENCODING the basename verdict: correct -> the exact expected FQN (the FQN scorer
then counts it correct); wrong -> upstream's `Class::method` (counts wrong);
none -> null (unresolved). Also prints greda-vs-upstream basename P/R per stratum.

Usage: score_upstream.py <callsites.jsonl> <greda-eval.json> <ff_edges.txt> <lv_edges.txt>
"""
import collections
import json
import sys


def bn(sym):
    """(class_basename, method) from `Ns\\Class::method` or `Class::method`."""
    if "::" not in sym:
        return (None, sym.rsplit("\\", 1)[-1])
    cls, m = sym.rsplit("::", 1)
    return (cls.rsplit("\\", 1)[-1], m)


def qname_bn(q):
    """(class_basename, method) from upstream dotted qname `proj.a.b.Class.method`."""
    segs = q.split(".")
    if len(segs) < 2:
        return (None, segs[-1])
    return (segs[-2], segs[-1])


def load_edges(path):
    """(file_basename, line) -> list of (class_basename, method) upstream targets."""
    doc = json.load(open(path))
    cols = doc["columns"]
    fi, li, ti = cols.index("f"), cols.index("line"), cols.index("target")
    out = collections.defaultdict(list)
    for row in doc["rows"]:
        f = row[fi].rsplit("/", 1)[-1]
        try:
            ln = int(row[li])
        except (ValueError, TypeError):
            continue
        out[(f, ln)].append(qname_bn(row[ti]))
    return out


def main():
    sites_path, greda_path, ff_path, lv_path = sys.argv[1:5]
    sites = [json.loads(l) for l in open(sites_path) if l.strip() and not l.startswith("#")]
    greda = {(p["file"], p["line"], p["col"]): p.get("predicted_decl_symbol")
             for p in json.load(open(greda_path))["predictions"]}
    up_edges = load_edges(ff_path)
    up_edges.update(load_edges(lv_path))

    up_preds = []
    # counts[engine][stratum] = [correct, wrong, none]
    counts = {"greda": collections.defaultdict(lambda: [0, 0, 0]),
              "upstream": collections.defaultdict(lambda: [0, 0, 0])}

    for s in sites:
        strat = s["stratum"]
        exp_bn = bn(s["expected_decl_symbol"])
        method = exp_bn[1]
        fbase = s["file"].rsplit("/", 1)[-1]

        # greda (basename identity, from its FQN prediction)
        g = greda.get((s["file"], s["line"], s["col"]))
        if g is None:
            counts["greda"][strat][2] += 1
        elif bn(g) == exp_bn:
            counts["greda"][strat][0] += 1
        else:
            counts["greda"][strat][1] += 1

        # upstream: among edges at (file,line) pick the one for THIS call (method match)
        cands = up_edges.get((fbase, s["line"]), [])
        same_method = [c for c in cands if c[1] == method]
        if not same_method:
            counts["upstream"][strat][2] += 1
            up_preds.append({"file": s["file"], "line": s["line"], "col": s["col"],
                             "predicted_decl_symbol": None})
        else:
            # correct if any candidate's class basename matches the concrete target
            if any(c == exp_bn for c in same_method):
                counts["upstream"][strat][0] += 1
                pred = s["expected_decl_symbol"]  # encode correct as exact FQN
            else:
                counts["upstream"][strat][1] += 1
                c = same_method[0]
                pred = f"{c[0]}::{c[1]}"
            up_preds.append({"file": s["file"], "line": s["line"], "col": s["col"],
                             "predicted_decl_symbol": pred})

    out = {"engine": "upstream", "predictions": up_preds}
    json.dump(out, open("bench/results/s4-upstream.json", "w"), indent=2)

    def pr(c, w, n):
        p = c / (c + w) if (c + w) else 0.0
        r = c / (c + w + n) if (c + w + n) else 0.0
        return p, r

    order = ["direct_static", "instance_typed_property", "facade", "container",
             "trait_lsb", "eloquent", "interface_dispatch"]
    sys.stderr.write("basename-identity precision/recall (fair to both engines):\n")
    for eng in ("greda", "upstream"):
        tc = tw = tn = 0
        parts = []
        for st in order:
            c, w, n = counts[eng][st]
            tc += c; tw += w; tn += n
            if c + w + n:
                p, r = pr(c, w, n)
                parts.append(f"{st}:P{p*100:.0f}/R{r*100:.0f}(n{c+w+n})")
        p, r = pr(tc, tw, tn)
        sys.stderr.write(f"  {eng}: overall P{p*100:.1f}% R{r*100:.1f}% | " + " ".join(parts) + "\n")


if __name__ == "__main__":
    main()
