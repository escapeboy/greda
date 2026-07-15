#!/usr/bin/env python3
"""Referee audit: raw nDCG candidates -> curated ndcg-set.jsonl. Referee policy ONLY.

This encodes the REFEREE's curation rules. It reads ONLY the mined query text and the
PR-diff symbol list (both independent of Greda — sourced from VCS). It NEVER consults
Greda's graph or retrieval, so it cannot work backward from the answer. Its job:

  1. DIFFUSE DROP  — >3 candidate symbols => no single identifiable symptom target; drop.
  2. SYMPTOM PICK  — for 2-3 symbols, pick the ONE the query's symptom points at:
       the symbol whose name lexically matches the query (prefix>=4 / substring).
       Exactly one match  -> auto-pick it.
       Zero or >1 match   -> FLAG for manual referee judgment (flagged.jsonl).
     1 symbol -> that symbol is the target.
  3. DIFFICULTY    — lexical if the PICKED symbol's name lexically matches the query
       (the user typed the symbol's word); else semantic (pure problem-language).
       Computed on the picked symptom ONLY. Reproducible, non-circular.

Manual picks (flagged) are resolved by the referee and appended via --merge-manual.
Output: ndcg-set.jsonl (auto-resolved), flagged.jsonl (needs referee), drops.jsonl.
"""
import json
import re
import sys

STOP = {
    "fix", "fixes", "fixed", "bug", "bugs", "issue", "issues", "error", "errors",
    "the", "when", "with", "and", "for", "not", "from", "into", "out", "add",
    "update", "updates", "updated", "make", "use", "using", "closes", "close",
    "resolve", "resolves", "chore", "feat", "does", "doesnt", "cant", "cannot",
    "properly", "correct", "correctly", "improve", "handle", "support", "allow",
}


def toks(s):
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", s)  # camelCase split
    s = re.sub(r"[_\-/.]", " ", s)
    return [w for w in re.findall(r"[a-zA-Z]{3,}", s.lower()) if w not in STOP]


def lexical_match(sym, qtokens):
    """A symbol token shares a >=4-char prefix with, or is a substring of, a query
    token (delete~deletion, validate~validation, publish~published)."""
    for st in toks(sym):
        for qt in qtokens:
            if st == qt:
                return True
            n = min(4, len(st), len(qt))
            if n >= 4 and st[:n] == qt[:n]:
                return True
            if len(st) >= 4 and (st in qt or qt in st):
                return True
    return False


def difficulty_of(sym, relevant_file, qtokens):
    """lexical if the query names the symbol OR its containing CLASS/file — either is
    BM25-findable, so it is not the semantic (user-doesn't-know-the-name) case. Checking
    the file/class name too PURIFIES the semantic stratum (the headline): a query like
    'Update ActivityHandler.php' targeting handle() is lexical, not semantic. Erring
    this way keeps the semantic bucket genuinely hard rather than flattering retrieval."""
    if lexical_match(sym, qtokens):
        return "lexical"
    if relevant_file:
        base = re.sub(r"\.php$", "", relevant_file.rsplit("/", 1)[-1])
        if lexical_match(base, qtokens):
            return "lexical"
    return "semantic"


def main() -> int:
    raw = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
    kept, flagged, drops = [], [], []
    for d in raw:
        syms = d["candidate_symbols"]
        q = d["query"]
        qt = toks(q)
        base = {
            "query": q,
            "corpus_type": d["corpus_type"],
            "repo": d["repo"],
            "source": d["source"],
            "merged_at": d.get("merged_at"),
            "pin_since": d.get("prefix_pin_since"),
            "symbol_files": d.get("symbol_files", {}),
        }
        if len(syms) > 3:
            drops.append({**base, "candidate_symbols": syms,
                          "drop_reason": f"diffuse: {len(syms)} symbols, no single symptom"})
            continue
        # Contentless query: after stripping bug-category words (fix/bug/error/null...),
        # fewer than 2 content tokens remain -> no retrievable intent (e.g. 'Fix
        # nullpointer', 'Fix type error'). Can't measure retrieval; drop uniformly.
        if len(set(qt)) < 2:
            drops.append({**base, "candidate_symbols": syms,
                          "drop_reason": f"contentless query (<2 content tokens): {q!r}"})
            continue
        if len(syms) == 1:
            pick = syms[0]
            rf = (d.get("symbol_files", {}).get(pick) or [None])[0]
            rec = {**base, "relevant_symbol": pick, "relevant_file": rf,
                   "difficulty": difficulty_of(pick, rf, qt), "pick_method": "single"}
            kept.append(rec)
            continue
        # 2-3 symbols: pick by lexical match to the query
        matches = [s for s in syms if lexical_match(s, qt)]
        if len(matches) == 1:
            pick = matches[0]
            rf = (d.get("symbol_files", {}).get(pick) or [None])[0]
            rec = {**base, "relevant_symbol": pick, "relevant_file": rf,
                   "difficulty": difficulty_of(pick, rf, qt), "pick_method": "auto-lexical",
                   "candidate_symbols": syms}
            kept.append(rec)
        else:
            flagged.append({**base, "candidate_symbols": syms,
                            "lexical_matches": matches})
    outdir = "bench/oracle"
    with open(f"{outdir}/ndcg-set.jsonl", "w") as f:
        for r in kept:
            f.write(json.dumps(r) + "\n")
    with open(f"{outdir}/flagged.jsonl", "w") as f:
        for r in flagged:
            f.write(json.dumps(r) + "\n")
    with open(f"{outdir}/drops.jsonl", "w") as f:
        for r in drops:
            f.write(json.dumps(r) + "\n")
    import collections
    kt = collections.Counter((r["corpus_type"], r["difficulty"]) for r in kept)
    print(f"auto-kept: {len(kept)}   flagged(manual): {len(flagged)}   drops: {len(drops)}")
    print("auto-kept by (type,difficulty):", dict(kt))
    return 0


if __name__ == "__main__":
    sys.exit(main())
