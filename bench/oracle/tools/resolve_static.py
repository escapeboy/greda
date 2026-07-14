r"""Join phpactor goto_definition responses with the static-request metadata and
resolve each target (path, offset) to an FQN via offset_to_fqn. Emits the static
oracle JSONL. phpactor -- NOT intelephense -- performed every resolution here.

Usage: resolve_static.py <responses.jsonl> <meta.jsonl> <corpus_root> <out_static.jsonl>
"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from offset_to_fqn import resolve as off_resolve


def main() -> None:
    resp_path, meta_path, root, out_path = sys.argv[1:5]
    responses = [ln.rstrip("\n") for ln in open(resp_path, encoding="utf-8")]
    metas = [json.loads(ln) for ln in open(meta_path, encoding="utf-8")]
    if len(responses) != len(metas):
        sys.stderr.write(
            f"WARN response/meta length mismatch: {len(responses)} vs {len(metas)}\n")
    n = min(len(responses), len(metas))

    file_cache: dict[str, str] = {}
    out = open(out_path, "w", encoding="utf-8")
    resolved = 0
    for i in range(n):
        meta = metas[i]
        raw = responses[i].strip()
        decl = None
        kind = None
        try:
            r = json.loads(raw) if raw else {}
        except json.JSONDecodeError:
            r = {}
        if r.get("action") == "open_file":
            p = r["parameters"]["path"]          # /app/<rel>
            off = int(r["parameters"]["offset"])
            rel = p[len("/app/"):] if p.startswith("/app/") else p.lstrip("/")
            tgt = os.path.join(root, rel)
            if tgt not in file_cache:
                try:
                    file_cache[tgt] = open(tgt, encoding="utf-8").read()
                except Exception:
                    file_cache[tgt] = ""
            src = file_cache[tgt]
            if src:
                decl, kind = off_resolve(src, off)
                if decl:
                    resolved += 1
        out.write(json.dumps({
            "file": meta["file"],
            "line": meta["line"],
            "col": meta["col"],
            "symbol": meta["symbol"],
            "callsite_text": meta["callsite_text"],
            "stratum": meta["stratum"],
            "resolved_decl_symbol": decl,
            "resolved_decl_kind": kind,
            "runtime_callee_fqn": meta["runtime_callee_fqn"],
            "caller_fqn": meta["caller_fqn"],
            "corpus": meta["corpus"],
        }, ensure_ascii=False) + "\n")
    out.close()
    sys.stderr.write(f"static resolved {resolved}/{n} sites -> {out_path}\n")


if __name__ == "__main__":
    main()
