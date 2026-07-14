r"""Compare the independent static oracle (phpactor) against the runtime oracle
on the shared call sites, per corpus and per call-site stratum. Prints a
markdown report to stdout.

Match categories per site (static resolved_decl_symbol vs runtime_callee_fqn):
  exact        : identical FQN.
  trait-decl   : phpactor resolved to the TRAIT that declares the method while
                 runtime reports the using class -- same method, coarser owner.
                 (resolved_kind == trait and method short-names match)
  iface-decl   : phpactor resolved to an interface declaration; runtime reports
                 the concrete class. (resolved_kind == interface, names match)
  same-method  : owners differ but method short-name matches and neither of the
                 above (e.g. parent/base-class declaration vs runtime subclass).
  disagree     : both resolved, method short-names differ.
  static-null  : phpactor could not resolve the site (type-inference gap).
"""
import json
import sys
from collections import defaultdict


def short(fqn):
    if not fqn:
        return None
    return fqn.split("::")[-1] if "::" in fqn else fqn.split("\\")[-1]


def categorize(rec):
    rt = rec["runtime_callee_fqn"]
    st = rec["resolved_decl_symbol"]
    kind = rec.get("resolved_decl_kind")
    if st is None:
        return "static-null"
    if st == rt:
        return "exact"
    if short(st) == short(rt):
        if kind == "trait":
            return "trait-decl"
        if kind == "interface":
            return "iface-decl"
        return "same-method"
    return "disagree"


def main():
    path = sys.argv[1]
    recs = [json.loads(l) for l in open(path, encoding="utf-8")]
    cats = ["exact", "trait-decl", "iface-decl", "same-method", "disagree", "static-null"]

    def blank():
        return {c: 0 for c in cats}

    by_corpus_stratum = defaultdict(blank)
    by_corpus = defaultdict(blank)
    overall = blank()
    for r in recs:
        c = categorize(r)
        by_corpus_stratum[(r["corpus"], r["stratum"])][c] += 1
        by_corpus[r["corpus"]][c] += 1
        overall[c] += 1

    def agree_line(d):
        total = sum(d.values())
        resolved = total - d["static-null"]
        # "agree" = static resolved to the same METHOD (exact + trait/iface/base owner)
        agree = d["exact"] + d["trait-decl"] + d["iface-decl"] + d["same-method"]
        exact = d["exact"]
        ar = f"{agree}/{resolved} ({100*agree/resolved:.1f}%)" if resolved else "0/0 (n/a)"
        er = f"{exact}/{resolved} ({100*exact/resolved:.1f}%)" if resolved else "0/0 (n/a)"
        return total, resolved, agree, exact, ar, er

    out = []
    out.append("| scope | sites | phpactor-resolved | method-agree | exact-FQN |")
    out.append("|---|---|---|---|---|")
    t, rs, ag, ex, ar, er = agree_line(overall)
    out.append(f"| **ALL** | {t} | {rs} | {ar} | {er} |")
    for corpus in sorted(by_corpus):
        t, rs, ag, ex, ar, er = agree_line(by_corpus[corpus])
        out.append(f"| {corpus} | {t} | {rs} | {ar} | {er} |")
    out.append("")
    out.append("### Per-stratum (method-agree over phpactor-resolved sites)")
    out.append("")
    out.append("| corpus | stratum | sites | resolved | exact | trait-decl | iface-decl | same-method | disagree | null |")
    out.append("|---|---|---|---|---|---|---|---|---|---|")
    for (corpus, stratum) in sorted(by_corpus_stratum):
        d = by_corpus_stratum[(corpus, stratum)]
        total = sum(d.values())
        resolved = total - d["static-null"]
        out.append(f"| {corpus} | {stratum} | {total} | {resolved} | {d['exact']} | "
                   f"{d['trait-decl']} | {d['iface-decl']} | {d['same-method']} | "
                   f"{d['disagree']} | {d['static-null']} |")

    print("\n".join(out))

    # dump concrete disagreements for the report
    print("\n<!-- DISAGREEMENTS -->")
    shown = 0
    for r in recs:
        if categorize(r) == "disagree" and shown < 25:
            print(f"DIS\t{r['corpus']}\t{r['file']}:{r['line']}\t{r['callsite_text'][:80]}\t"
                  f"RT={r['runtime_callee_fqn']}\tST={r['resolved_decl_symbol']}")
            shown += 1


if __name__ == "__main__":
    main()
