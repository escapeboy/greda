#!/usr/bin/env python3
"""Full-corpus call-edge RECALL: Greda vs upstream, on the runtime oracle.

The 107-site set measures PRECISION (are emitted edges right). This measures
RECALL (does the graph HAVE the edge) over the whole ~46k-edge oracle — the
question blast_radius / trace-callers depends on, and where upstream cratered
(R30 on the 107 set). Referee-owned: scores each engine's OUTPUT against the
independent runtime oracle; it does not produce ground truth.

IDENTITY (the same class-basename::method convention as score_upstream.py, so the
comparison is fair to upstream's dotted directory-path node ids):
  - caller  -> "ClassBasename::method"
  - callee  -> "method"  (method-name only: Greda's SYNTACTIC tier resolves the
               callee's NAME but not its class without LSP, so method-name is the
               common denominator across all three sources; class-resolved recall
               is the LSP-tier follow-up, tracked separately.)

SCOPE: Greda indexes app code and skips vendor/ (SKIP_DIRS). So two denominators
are reported, never conflated:
  - in_scope : oracle edges whose caller the engine actually indexed (fair to an
               app-only indexer — "of what you cover, how much do you have").
  - raw      : all oracle app+vendor edges (an honest lower bound; an app-only
               indexer is penalised for dependency edges it never sees).

Usage: score_recall.py <oracle.jsonl> <upstream-binary> <out.json>
Corpus map is hard-wired below (the pinned corpora this bench uses).
"""
import json
import os
import subprocess
import sqlite3
import sys


CORPORA = "/Users/katsarov/htdocs/greda-corpora"

# corpus label in the oracle -> (greda sqlite db, upstream project name)
MAP = {
    "firefly-iii": (
        f"{CORPORA}/firefly-iii/.greda/firefly.db",
        "ff-full",
    ),
    "laravel/framework": (
        f"{CORPORA}/laravel-framework/.greda/laravel.db",
        "laravel-full",
    ),
}


def cls_method_key(fqn: str):
    """A caller FQN -> 'ClassBasename::method', or None if it has no method."""
    if "::" not in fqn:
        return None
    cls, _, meth = fqn.rpartition("::")
    cls_base = cls.replace("/", "\\").split("\\")[-1]
    if not cls_base or not meth:
        return None
    return f"{cls_base}::{meth}"


def callee_meth(fqn: str):
    """A callee FQN -> bare method name."""
    return fqn.rpartition("::")[2] if "::" in fqn else fqn


def dotted_caller_key(qn: str):
    """Upstream dotted id 'proj.a.b.Class.method' -> 'Class::method'."""
    segs = qn.split(".")
    if len(segs) < 2:
        return None
    return f"{segs[-2]}::{segs[-1]}"


def dotted_callee_meth(qn: str):
    return qn.split(".")[-1]


def load_oracle(path):
    """corpus -> {'edges': set((caller_key, callee_meth)), 'callers': set,
    'vendor_edges': int, 'app_edges': int}."""
    corp = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            e = json.loads(line)
            caller = e.get("caller_fqn")
            callee = e.get("callee_fqn")
            if caller is None or callee is None:
                continue  # collapsed callee-only rows
            c = e.get("corpus")
            if c not in MAP:
                continue
            ck = cls_method_key(caller)
            if ck is None:
                continue
            cm = callee_meth(callee)
            d = corp.setdefault(c, {"edges": set(), "callers": set(),
                                    "vendor": 0, "app": 0,
                                    "app_edges": set(), "app_callers": set()})
            d["edges"].add((ck, cm))
            d["callers"].add(ck)
            if e.get("file", "").startswith("vendor/"):
                d["vendor"] += 1
            else:
                d["app"] += 1
                d["app_edges"].add((ck, cm))
                d["app_callers"].add(ck)
    return corp


def greda_edges(db_path):
    """set((caller_key, callee_meth)), set(caller_key) from a Greda .greda db."""
    con = sqlite3.connect(db_path)
    edges, callers = set(), set()
    q = ("SELECT s.qname, d.qname FROM edges e "
         "JOIN nodes s ON e.src=s.id JOIN nodes d ON e.dst=d.id "
         "WHERE e.edge_type='CALLS'")
    for src, dst in con.execute(q):
        ck = cls_method_key(src)
        if ck is None:
            continue
        edges.add((ck, callee_meth(dst)))
        callers.add(ck)
    con.close()
    return edges, callers


def upstream_edges(binary, project):
    out = subprocess.run(
        [binary, "cli", "query_graph",
         json.dumps({"project": project,
                     "query": "MATCH (a)-[:CALLS]->(b) "
                              "RETURN a.qualified_name, b.qualified_name LIMIT 2000000"})],
        capture_output=True, text=True,
        env={**os.environ, "CBM_ALLOWED_ROOT": CORPORA},
    )
    # The server prints log lines before the JSON; take the last JSON object line.
    doc = None
    for line in out.stdout.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                doc = json.loads(line)
            except json.JSONDecodeError:
                pass
    edges, callers = set(), set()
    if doc:
        for a, b in doc.get("rows", []):
            ck = dotted_caller_key(a)
            if ck is None:
                continue
            edges.add((ck, dotted_callee_meth(b)))
            callers.add(ck)
    return edges, callers


def recall(truth_edges, truth_callers, engine_edges, engine_callers):
    """(in_scope_recall, raw_recall, hits, in_scope_denom, raw_denom)."""
    raw_denom = len(truth_edges)
    raw_hits = len(truth_edges & engine_edges)
    in_scope_truth = {(ck, cm) for (ck, cm) in truth_edges if ck in engine_callers}
    in_denom = len(in_scope_truth)
    in_hits = len(in_scope_truth & engine_edges)
    return (
        round(in_hits / in_denom, 4) if in_denom else None,
        round(raw_hits / raw_denom, 4) if raw_denom else None,
        in_hits, in_denom, raw_hits, raw_denom,
    )


def main():
    oracle_path, binary, out_path = sys.argv[1], sys.argv[2], sys.argv[3]
    corp = load_oracle(oracle_path)
    report = {
        "_doc": "Full-corpus call-edge recall, Greda vs upstream, on the runtime "
                "oracle. Identity: caller ClassBasename::method, callee method-name "
                "(syntactic tier). in_scope = oracle edges whose caller the engine "
                "indexed; raw = all oracle app+vendor edges. See score_recall.py.",
        "identity": "caller=ClassBasename::method, callee=method-name (syntactic)",
        "corpora": {},
    }
    for label, (gdb, uproj) in MAP.items():
        if label not in corp:
            continue
        d = corp[label]
        ge, gc = greda_edges(gdb)
        ue, uc = upstream_edges(binary, uproj)

        # App-code scope (what Greda is responsible for): use app_edges/app_callers.
        app_edges, app_callers = d["app_edges"], d["app_callers"]
        g = recall(app_edges, app_callers, ge, gc)
        u = recall(app_edges, app_callers, ue, uc)
        report["corpora"][label] = {
            "oracle_app_edges": d["app"],
            "oracle_vendor_edges": d["vendor"],
            "distinct_app_callers": len(app_callers),
            "greda": {
                "calls_edges": len(ge),
                "in_scope_recall": g[0], "in_scope": f"{g[2]}/{g[3]}",
                "raw_recall": g[1], "raw": f"{g[4]}/{g[5]}",
            },
            "upstream": {
                "calls_edges": len(ue),
                "in_scope_recall": u[0], "in_scope": f"{u[2]}/{u[3]}",
                "raw_recall": u[1], "raw": f"{u[4]}/{u[5]}",
            },
        }
    with open(out_path, "w") as f:
        json.dump(report, f, indent=2)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
