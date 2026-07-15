#!/usr/bin/env python3
r"""Parse an xdebug trace (trace_format=1, WITH collect_params) into executed call
edges AND apply the SEMANTIC dispatch-frame collapse (build-plan S4).

Emits three kinds of edge record (JSONL):
  kind="direct"     a normal call; callee is the real method.
  kind="immediate"  a call whose immediate callee is a dispatch frame
                    (Facade::__callStatic, Model::__call, …) — the SECONDARY label.
  kind="collapsed"  the same user site, resolved to the concrete forwarded target —
                    the PRIMARY (headline) label, tagged with `via` and `chain`.

### Collapse is SEMANTIC (method-name identity), not positional.

The originally-invoked method name is `__call`/`__callStatic`'s first argument
(needs xdebug.collect_params). Within the dispatch subtree, the label is the frame
whose METHOD BASENAME equals that invoked name, after per-`via` rewrites
(name-rewrites.json): facade → name; eloquent → name or `scope{Ucfirst}`; macro →
name else the forwarded Closure's DEFINITION SITE. Consecutive dispatch frames on
the path to the match: MAX 4. No match / chain>4 => the site is dropped_unusable —
NEVER a positional fallback, NEVER a miss.

Usage: collapse_trace.py <trace.xt> <corpus-label> <mount-prefix> \
         <dispatch-frames.json> <name-rewrites.json> >> out.jsonl   (summary→stderr)
"""
import json
import re
import sys

INCLUDE_NAMES = {"include", "require", "include_once", "require_once", "eval"}
DROP_PREFIXES = (
    "PHPUnit\\", "SebastianBergmann\\", "Composer\\Autoload\\", "Composer\\",
    "PharIo\\", "DeepCopy\\", "Doctrine\\Deprecations\\", "PHPStan\\",
    "Mockery\\Loader\\",
)
CLOSURE_RE = re.compile(r"\{closure:([^:]+):(\d+)")
QUOTED_RE = re.compile(r"^'(.*)'$")
CALLABLE_METHOD_RE = re.compile(r"'([A-Za-z_][A-Za-z0-9_]*)'\s*\]?\s*$")


def normalize(name: str) -> str:
    return name.replace("->", "::")


def dropped(name: str) -> bool:
    return any(name.startswith(p) for p in DROP_PREFIXES)


def basename(fqn: str):
    if "{closure" in fqn:
        return None
    if "::" in fqn:
        return fqn.rsplit("::", 1)[-1]
    return fqn.rsplit("\\", 1)[-1]


def closure_site(fqn: str, prefix: str):
    m = CLOSURE_RE.search(fqn)
    if not m:
        return None
    f = m.group(1)
    if f.startswith(prefix):
        f = f[len(prefix):]
    return f"Closure@{f}:{m.group(2)}"


def load_policy(disp_path, rewrite_path):
    disp = json.load(open(disp_path))
    frames = {normalize(e["match"]): e for e in disp["frames"]}
    rw = json.load(open(rewrite_path))["rewrites"]
    return frames, int(disp.get("max_chain", 4)), rw


def candidates_for(via, name, rw):
    spec = rw.get(via, {"candidates": ["{name}"]})
    out = []
    up = (name[0].upper() + name[1:]) if name else ""
    for tmpl in spec.get("candidates", ["{name}"]):
        out.append(tmpl.replace("{name}", name).replace("scope{Name}", "scope" + up))
    return out, spec.get("closure_fallback", False)


def arg0_name(fields, frame_spec):
    """The invoked method name from collect_params arg0."""
    if len(fields) <= 11:
        return None
    a0 = fields[11].strip()
    if frame_spec.get("name_from") == "callable":
        m = CALLABLE_METHOD_RE.search(a0)      # [..,'method'] or 'Class::method'
        if m:
            return m.group(1)
        m = re.search(r"::([A-Za-z_][A-Za-z0-9_]*)'?$", a0)
        return m.group(1) if m else None
    m = QUOTED_RE.match(a0)                     # __call/__callStatic: arg0 = 'method'
    return m.group(1) if m else None


class Frame:
    __slots__ = ("name", "level", "is_dispatch", "via", "caller_fqn", "caller_file",
                 "caller_line", "candidates", "closure_fb", "match", "match_hops")

    def __init__(self, name, level, is_dispatch, via, caller_fqn, caller_file, caller_line):
        self.name = name
        self.level = level
        self.is_dispatch = is_dispatch
        self.via = via
        self.caller_fqn = caller_fqn
        self.caller_file = caller_file
        self.caller_line = caller_line
        self.candidates = []
        self.closure_fb = False
        self.match = None        # (label, hops)
        self.match_hops = 99


def main():
    trace_path, corpus, prefix, disp_path, rw_path = sys.argv[1:6]
    if not prefix.endswith("/"):
        prefix += "/"
    dispatch, max_chain, rw = load_policy(disp_path, rw_path)

    stack: dict[int, Frame] = {}
    active: list[Frame] = []        # dispatch frames currently open
    direct, immediate, collapsed = set(), set(), set()
    dropped_unusable = 0
    internal_seen = 0

    def rel_of(cf):
        return cf[len(prefix):] if cf.startswith(prefix) else None

    with open(trace_path, "r", errors="replace") as fh:
        for line in fh:
            f = line.rstrip("\n").split("\t")
            if len(f) < 3:
                continue
            try:
                level = int(f[0])
            except ValueError:
                continue
            rtype = f[2]

            if rtype == "0":
                if len(f) < 10:
                    continue
                raw = f[5]
                userdef = f[6] == "1"
                caller_file = f[8]
                name = normalize(raw)
                spec = dispatch.get(name)
                is_disp = spec is not None
                via = spec["via"] if spec else None
                parent = stack.get(level - 1)
                caller_fqn = "{main}" if (parent is None or parent.name == "{main}") else parent.name

                fr = Frame(name, level, is_disp, via, caller_fqn, caller_file, f[9])
                if is_disp:
                    invoked = arg0_name(f, spec)
                    if invoked:
                        fr.candidates, fr.closure_fb = candidates_for(via, invoked, rw)
                    else:
                        fr.candidates, fr.closure_fb = candidates_for(via, "", rw)

                # name-identity matching against every open dispatch ancestor
                bn = basename(name)
                for d in active:
                    if d.level >= level:
                        continue
                    hops = sum(1 for lv, fx in stack.items()
                               if d.level <= lv < level and fx.is_dispatch)
                    if hops > max_chain or hops >= d.match_hops:
                        continue
                    if bn and bn in d.candidates:
                        d.match, d.match_hops = (name, hops), hops
                    elif d.closure_fb and d.match is None and "{closure" in name:
                        cs = closure_site(name, prefix)
                        if cs:
                            d.match, d.match_hops = (cs, hops), hops

                stack[level] = fr
                for k in [x for x in stack if x > level]:
                    del stack[k]
                if is_disp:
                    active.append(fr)

                if not userdef:
                    internal_seen += 1
                    continue
                if raw in INCLUDE_NAMES or dropped(raw) or dropped(caller_fqn):
                    continue
                rel = rel_of(caller_file)
                if rel is None:
                    continue
                try:
                    ln = int(f[9])
                except ValueError:
                    continue
                if is_disp:
                    immediate.add((caller_fqn, name, rel, ln, via))
                else:
                    direct.add((caller_fqn, name, rel, ln))

            elif rtype == "1":
                fr = stack.pop(level, None)
                if fr is None or not fr.is_dispatch:
                    continue
                if active and active[-1] is fr:
                    active.pop()
                elif fr in active:
                    active.remove(fr)
                # emit only when called from a genuine user site in the corpus
                rel = rel_of(fr.caller_file)
                if rel is None or fr.caller_fqn in dispatch or dropped(fr.caller_fqn):
                    continue
                try:
                    ln = int(fr.caller_line)
                except ValueError:
                    continue
                if fr.match is not None:
                    label, hops = fr.match
                    collapsed.add((fr.caller_fqn, label, rel, ln, fr.via, hops))
                else:
                    dropped_unusable += 1

    out = sys.stdout
    for c, e, rel, ln in sorted(direct):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel,
                              "line": ln, "corpus": corpus, "kind": "direct"},
                             ensure_ascii=False) + "\n")
    for c, e, rel, ln, via in sorted(immediate):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel, "line": ln,
                              "corpus": corpus, "kind": "immediate", "via": via},
                             ensure_ascii=False) + "\n")
    for c, e, rel, ln, via, ch in sorted(collapsed):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel, "line": ln,
                              "corpus": corpus, "kind": "collapsed", "via": via, "chain": ch},
                             ensure_ascii=False) + "\n")
    sys.stderr.write(
        f"[{trace_path}] direct={len(direct)} immediate={len(immediate)} "
        f"collapsed={len(collapsed)} dropped_unusable={dropped_unusable} "
        f"internal_skipped={internal_seen}\n")


if __name__ == "__main__":
    main()
