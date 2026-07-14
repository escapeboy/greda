r"""Build phpactor goto_definition requests for a stratified sample of the
call sites captured by the runtime oracle, so the two oracles resolve the SAME
sites (enabling direct agreement analysis).

For each sampled runtime edge (caller_file, line, callee short-name) we locate
the callee identifier token on that source line, compute its byte offset, tag a
call-site stratum from the surrounding syntax, and emit:
  - phpactor_requests.jsonl : one goto_definition request per line (for the
    container loop to feed to `phpactor rpc`)
  - static_meta.jsonl       : parallel metadata (same order) to join responses.

Usage: gen_static_requests.py <runtime.jsonl> <corpus_root> <corpus_label> \
           <out_requests.jsonl> <out_meta.jsonl> <cap_per_stratum>
"""
import json
import os
import re
import sys
import random

random.seed(1234)


def short_name(callee_fqn: str) -> str:
    # Namespace\Class::method -> method ; Namespace\func -> func
    tail = callee_fqn.split("::")[-1] if "::" in callee_fqn else callee_fqn.split("\\")[-1]
    return tail


def callsite_stratum(line_text: str, tok_col: int, callee_fqn: str) -> str:
    pre = line_text[:tok_col]
    # nearest operator immediately before the token
    m = re.search(r"(self|static|parent)::\s*$", pre)
    if m:
        return "static-self-binding"
    m = re.search(r"([A-Za-z0-9_\\]+)::\s*$", pre)
    if m:
        return "direct-static"
    if re.search(r"->\s*$", pre):
        return "instance-call"
    if re.search(r"\\?[A-Za-z0-9_\\]+\(\s*$", pre) or pre.strip().endswith("("):
        return "function-or-new"
    return "other"


def find_token_offset(source: str, line_no: int, name: str):
    """Return (byte_offset, col_in_line, line_text) of `name` on line_no."""
    lines = source.splitlines(keepends=True)
    if line_no < 1 or line_no > len(lines):
        return None
    line_text = lines[line_no - 1]
    # byte offset of start of this line
    line_start = sum(len(l) for l in lines[:line_no - 1])
    # find `name` as a word on the line (prefer one preceded by :: or ->)
    best = None
    for m in re.finditer(r"(?<![A-Za-z0-9_])" + re.escape(name) + r"(?![A-Za-z0-9_])", line_text):
        col = m.start()
        pre = line_text[:col]
        score = 2 if re.search(r"(::|->)\s*$", pre) else 1
        if best is None or score > best[0]:
            best = (score, col)
    if best is None:
        return None
    col = best[1]
    return line_start + col, col, line_text.rstrip("\n")


def main() -> None:
    (rt, root, label, out_req, out_meta, cap) = sys.argv[1:7]
    cap = int(cap)

    buckets: dict[str, list] = {}
    seen_sites = set()
    for ln in open(rt, encoding="utf-8"):
        e = json.loads(ln)
        if e["corpus"] != label:
            continue
        caller = e["caller_fqn"]
        if "{closure" in caller or caller == "{main}":
            continue  # closures/main: no stable declaration line to anchor
        callee = e["callee_fqn"]
        name = short_name(callee)
        if not re.fullmatch(r"[A-Za-z0-9_]+", name):
            continue
        key = (e["file"], e["line"], name)
        if key in seen_sites:
            continue
        seen_sites.add(key)
        path = os.path.join(root, e["file"])
        if not os.path.isfile(path):
            continue
        buckets.setdefault(e["file"], []).append((e, name))

    # flatten, then we classify after reading each file once
    req_out = open(out_req, "w", encoding="utf-8")
    meta_out = open(out_meta, "w", encoding="utf-8")
    strata_count: dict[str, int] = {}
    idx = 0
    files = list(buckets.items())
    random.shuffle(files)
    for rel, items in files:
        path = os.path.join(root, rel)
        try:
            source = open(path, encoding="utf-8").read()
        except Exception:
            continue
        random.shuffle(items)
        for e, name in items:
            got = find_token_offset(source, e["line"], name)
            if not got:
                continue
            offset, col, line_text = got
            stratum = callsite_stratum(line_text, col, e["callee_fqn"])
            if strata_count.get(stratum, 0) >= cap:
                continue
            strata_count[stratum] = strata_count.get(stratum, 0) + 1
            req = {"action": "goto_definition",
                   "parameters": {"source": source, "offset": offset,
                                  "path": "/app/" + rel}}
            req_out.write(json.dumps(req, ensure_ascii=False) + "\n")
            meta_out.write(json.dumps({
                "idx": idx, "file": rel, "line": e["line"], "col": col + 1,
                "symbol": name, "callsite_text": line_text.strip()[:200],
                "stratum": stratum,
                "runtime_callee_fqn": e["callee_fqn"],
                "caller_fqn": e["caller_fqn"],
                "corpus": label,
            }, ensure_ascii=False) + "\n")
            idx += 1
    req_out.close()
    meta_out.close()
    sys.stderr.write(f"generated {idx} requests; strata={strata_count}\n")


if __name__ == "__main__":
    main()
