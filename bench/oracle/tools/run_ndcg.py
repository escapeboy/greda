#!/usr/bin/env python3
"""S5 nDCG@10 harness — the referee scores retrieval; it never imports greda-core.

Drives `greda search` (3 modes: rrf / bm25 / vector — full + two ablation floors) as
an EXTERNAL process over the curated oracle (ndcg-set-final.jsonl), and scores
nDCG@10 with single-relevant, file+symbol matching. Aggregates by system ×
corpus-type × difficulty. Upstream (codebase-memory-mcp semantic_query) is scored the
same way by a sibling driver so the comparison is apples-to-apples.

Subcommands:
  index         index every corpus with embeddings into a fresh db (once)
  score-greda   run the 3 greda modes over all queries -> results/s5-greda.json
  report        print the strata table from a results file

nDCG@10 (binary, one relevant symbol): DCG = 1/log2(rank+1) if the target is in the
top-10 at 1-indexed `rank`, else 0; IDCG = 1 (ideal: target at rank 1). So the score
is the reciprocal-log rank — standard for single-relevant retrieval.
"""
import json
import math
import subprocess
import sys
from pathlib import Path

CORPORA = "/Users/katsarov/htdocs/greda-corpora-s5"
BIN = "target/aarch64-apple-darwin/release/greda"
MODEL = "/Users/katsarov/htdocs/greda-models/jina/onnx/model_fp16.onnx"
TOK = "/Users/katsarov/htdocs/greda-models/jina/tokenizer.json"
# Remote backend (ADR-0010) wins when GREDA_EMBED_ENDPOINT is exported; otherwise
# local ort (jina) via GREDA_MODEL/TOKENIZER. Same jina model either way -> S5 valid.
import os as _os
if _os.environ.get("GREDA_EMBED_ENDPOINT"):
    ENV = {k: _os.environ[k] for k in
           ("GREDA_EMBED_ENDPOINT", "GREDA_EMBED_MODEL", "GREDA_EMBED_KEY")
           if k in _os.environ}
    ENV["RUST_LOG"] = "error"
else:
    ENV = {"GREDA_MODEL": MODEL, "GREDA_TOKENIZER": TOK, "RUST_LOG": "error"}

# repo -> (checkout dir, project name)
REPO_DIR = {
    "pixelfed/pixelfed": ("pixelfed-app", "pixelfed"),
    "koel/koel": ("koel-app", "koel"),
    "grokability/snipe-it": ("snipeit-app", "snipeit"),
    "bagisto/bagisto": ("bagisto-app", "bagisto"),
    "firefly-iii/firefly-iii": ("firefly-app", "firefly"),
    "akaunting/akaunting": ("akaunting-app", "akaunting"),
    "monicahq/monica": ("monica-app", "monica"),
    "symfony/symfony": ("symfony", "symfony"),
}


def db_for(repo):
    d, name = REPO_DIR[repo]
    return f"{CORPORA}/{d}/.greda/{name}.db"


def sym_matches(qname, sym):
    """A retrieved FQN matches the bare target symbol if its trailing method or
    class segment equals it (App\\X::handle ~ handle; A\\B\\ScrobbleJob ~ ScrobbleJob)."""
    if qname == sym:
        return True
    tail_method = qname.split("::")[-1]
    tail_class = qname.replace("::", "\\").split("\\")[-1]
    return sym in (tail_method, tail_class)


def same_file(a, b):
    """Path-format tolerant: equal, or one is a path-suffix of the other, or same
    basename. Symbol match adds the precision, so basename equality is safe here."""
    if not a or not b:
        return False
    if a == b or a.endswith("/" + b) or b.endswith("/" + a):
        return True
    return a.rsplit("/", 1)[-1] == b.rsplit("/", 1)[-1]


def relevant(hit, target):
    """hit={qname,file}; target has relevant_symbol + optional relevant_file."""
    rf = target.get("relevant_file")
    if rf and not same_file(hit.get("file", ""), rf):
        return False
    return sym_matches(hit["qname"], target["relevant_symbol"])


def ndcg_at_10(hits, target):
    for i, h in enumerate(hits[:10], start=1):
        if relevant(h, target):
            return 1.0 / math.log2(i + 1)
    return 0.0


def greda_search(db, query, mode, k=10):
    import os
    env = {**os.environ, **ENV}
    out = subprocess.run(
        [BIN, "search", query, "--db", db, "--mode", mode, "--k", str(k)],
        capture_output=True, text=True, env=env, timeout=120,
    )
    if out.returncode != 0:
        return None
    try:
        return json.loads(out.stdout.strip().splitlines()[-1])
    except (json.JSONDecodeError, IndexError):
        return None


def cmd_index():
    import os
    for repo, (d, name) in REPO_DIR.items():
        root = f"{CORPORA}/{d}"
        db = Path(root) / ".greda" / f"{name}.db"
        for suf in ("", "-wal", "-shm"):
            p = Path(str(db) + suf)
            if p.exists():
                p.unlink()
        print(f"indexing {name} ...", flush=True)
        env = {**os.environ, **ENV}
        r = subprocess.run([BIN, "index", root, "--project", name, "--embed"],
                           capture_output=True, text=True, env=env)
        tail = [l for l in r.stderr.splitlines() if "embedded" in l or "index:" in l]
        print("  " + (tail[-1] if tail else f"rc={r.returncode}"), flush=True)


def cmd_score_greda():
    rows = [json.loads(l) for l in open("bench/oracle/ndcg-set-final.jsonl") if l.strip()]
    modes = ["rrf", "bm25", "vector"]
    per = {m: [] for m in modes}  # each entry: (corpus_type, difficulty, score)
    for i, q in enumerate(rows):
        db = db_for(q["repo"])
        for m in modes:
            hits = greda_search(db, q["query"], m)
            score = ndcg_at_10(hits, q) if hits is not None else 0.0
            per[m].append((q["corpus_type"], q["difficulty"], score))
        if i % 25 == 0:
            print(f"  scored {i}/{len(rows)}", flush=True)
    out = {"n": len(rows), "modes": {}}
    for m in modes:
        out["modes"][m] = aggregate(per[m])
    Path("bench/results").mkdir(exist_ok=True)
    json.dump(out, open("bench/results/s5-greda.json", "w"), indent=2)
    print_report(out)


def aggregate(entries):
    import collections
    buckets = collections.defaultdict(list)
    for ct, diff, s in entries:
        buckets[("all", "all")].append(s)
        buckets[(ct, "all")].append(s)
        buckets[(ct, diff)].append(s)
    return {f"{ct}|{diff}": round(sum(v) / len(v), 4) for (ct, diff), v in sorted(buckets.items())}


def print_report(out):
    print(f"\n=== Greda nDCG@10  (n={out['n']}) ===")
    keys = ["all|all", "laravel-app|all", "laravel-app|semantic", "laravel-app|lexical",
            "framework|all", "framework|semantic", "framework|lexical"]
    hdr = "stratum".ljust(26) + "".join(m.rjust(9) for m in out["modes"])
    print(hdr)
    for k in keys:
        line = k.ljust(26)
        for m in out["modes"]:
            v = out["modes"][m].get(k)
            line += (f"{v:.4f}".rjust(9) if v is not None else "—".rjust(9))
        print(line)


def cmd_report():
    print_report(json.load(open(sys.argv[2] if len(sys.argv) > 2 else "bench/results/s5-greda.json")))


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "score-greda"
    {"index": cmd_index, "score-greda": cmd_score_greda, "report": cmd_report}[cmd]()
