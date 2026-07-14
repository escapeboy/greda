#!/usr/bin/env python3
r"""Parse an xdebug trace (trace_format=1) into executed call edges AND apply the
dispatch-frame collapse policy (build-plan S4, bench/oracle/dispatch-frames.json).

Emits three kinds of edge record (JSONL):
  kind="direct"     a normal call; callee is the real method.
  kind="immediate"  a call whose immediate callee is a dispatch frame
                    (e.g. Facade::__callStatic) — the SECONDARY label.
  kind="collapsed"  the same user call site, resolved through the dispatch chain
                    to the concrete target — the PRIMARY (headline) label, tagged
                    with `via` and `chain`.

### Why "forwarding (last) child", not "first non-dispatch child"

Empirically (docs + probe), a facade dispatch looks like:
    Facade::__callStatic            @ user.php:13     <- user site
      Facade::getFacadeRoot         (resolves the instance — a SIDE call, FIRST)
      Concrete->method              (the FORWARDED call — LAST child)      <- target
The literal "first non-dispatch child" yields `getFacadeRoot` (wrong). The
forwarded target is the dispatch frame's LAST user-defined direct child. If that
child is itself a dispatch frame, recurse (consecutive dispatch frames, MAX 4).
Chain > 4 (or no target) => the site is UNUSABLE: dropped, and counted — NOT a miss.

Usage: collapse_trace.py <trace.xt> <corpus-label> <mount-prefix> \
         <dispatch-frames.json> >> out.jsonl   (summary to stderr)
"""
import json
import sys

INCLUDE_NAMES = {"include", "require", "include_once", "require_once", "eval"}
DROP_PREFIXES = (
    "PHPUnit\\", "SebastianBergmann\\", "Composer\\Autoload\\", "Composer\\",
    "PharIo\\", "DeepCopy\\", "Doctrine\\Deprecations\\", "PHPStan\\",
    "Mockery\\Loader\\",
)


def normalize(name: str) -> str:
    return name.replace("->", "::")


def dropped(name: str) -> bool:
    return any(name.startswith(p) for p in DROP_PREFIXES)


def load_dispatch(path):
    spec = json.load(open(path))
    m = {}
    for e in spec["frames"]:
        m[normalize(e["match"])] = e["via"]
    return m, int(spec.get("max_chain", 4))


class Frame:
    __slots__ = ("name", "userdef", "caller_fqn", "caller_file", "caller_line",
                 "is_dispatch", "via", "last_child", "resolved", "chain")

    def __init__(self, name, userdef, caller_fqn, caller_file, caller_line, is_dispatch, via):
        self.name = name
        self.userdef = userdef
        self.caller_fqn = caller_fqn
        self.caller_file = caller_file
        self.caller_line = caller_line
        self.is_dispatch = is_dispatch
        self.via = via
        self.last_child = None      # last user-defined direct child Frame
        self.resolved = None        # (concrete_name, via, chain) once known
        self.chain = 0


def main() -> None:
    trace_path, corpus, prefix, disp_path = sys.argv[1:5]
    if not prefix.endswith("/"):
        prefix += "/"
    dispatch, max_chain = load_dispatch(disp_path)

    stack: dict[int, Frame] = {}
    direct = set()       # (caller, callee, rel, line)
    immediate = set()    # (caller, callee=frame, rel, line, via)
    collapsed = set()    # (caller, concrete, rel, line, via, chain)
    dropped_unusable = 0
    internal_seen = 0

    def rel_of(caller_file):
        return caller_file[len(prefix):] if caller_file.startswith(prefix) else None

    with open(trace_path, "r", errors="replace") as fh:
        for line in fh:
            f = line.rstrip("\n").split("\t")
            if len(f) < 3:
                continue
            rtype = f[2]
            try:
                level = int(f[0])
            except ValueError:
                continue

            if rtype == "0":
                if len(f) < 10:
                    continue
                raw = f[5]
                userdef = f[6] == "1"
                caller_file = f[8]
                parent = stack.get(level - 1)
                name = normalize(raw)
                is_disp = name in dispatch
                via = dispatch.get(name)

                caller_fqn = "{main}" if (parent is None or parent.name == "{main}") else parent.name
                fr = Frame(name, userdef, caller_fqn, caller_file, f[9], is_disp, via)
                # register as parent's last user-defined direct child
                if parent is not None and userdef and raw not in INCLUDE_NAMES and not dropped(raw):
                    parent.last_child = fr
                stack[level] = fr
                for k in [x for x in stack if x > level]:
                    del stack[k]

                if not userdef:
                    internal_seen += 1
                    continue
                if raw in INCLUDE_NAMES or dropped(raw) or dropped(caller_fqn):
                    continue
                try:
                    line_no = int(f[9])
                except ValueError:
                    continue
                rel = rel_of(caller_file)
                if rel is None:
                    continue

                if is_disp:
                    immediate.add((caller_fqn, name, rel, line_no, via))
                else:
                    direct.add((caller_fqn, name, rel, line_no))

            elif rtype == "1":
                fr = stack.pop(level, None)
                if fr is None or not fr.is_dispatch:
                    continue
                # Resolve this dispatch frame's concrete target = forwarding (last)
                # child, recursing through consecutive dispatch frames (max_chain).
                lc = fr.last_child
                if lc is None:
                    fr.resolved = None
                elif lc.is_dispatch:
                    if lc.resolved is not None and lc.resolved[2] + 1 <= max_chain:
                        tgt, _, ch = lc.resolved
                        fr.resolved = (tgt, fr.via, ch + 1)
                    else:
                        fr.resolved = None  # chain too deep / child unusable
                else:
                    fr.resolved = (lc.name, fr.via, 1)

                # Emit a collapsed edge ONLY when this dispatch frame was called
                # from a genuine user site in the corpus (not from dispatch
                # machinery — those inner frames just feed their parent's walk).
                caller_is_dispatch = fr.caller_fqn in dispatch
                rel = rel_of(fr.caller_file)
                if rel is not None and not caller_is_dispatch and not dropped(fr.caller_fqn):
                    try:
                        line_no = int(fr.caller_line)
                    except ValueError:
                        line_no = -1
                    if fr.resolved is not None and line_no >= 0:
                        tgt, via, ch = fr.resolved
                        collapsed.add((fr.caller_fqn, tgt, rel, line_no, via, ch))
                    else:
                        dropped_unusable += 1

    out = sys.stdout
    for c, e, rel, ln in sorted(direct):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel,
                              "line": ln, "corpus": corpus, "kind": "direct"},
                             ensure_ascii=False) + "\n")
    for c, e, rel, ln, via in sorted(immediate):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel,
                              "line": ln, "corpus": corpus, "kind": "immediate",
                              "via": via}, ensure_ascii=False) + "\n")
    for c, e, rel, ln, via, ch in sorted(collapsed):
        out.write(json.dumps({"caller_fqn": c, "callee_fqn": e, "file": rel,
                              "line": ln, "corpus": corpus, "kind": "collapsed",
                              "via": via, "chain": ch}, ensure_ascii=False) + "\n")

    sys.stderr.write(
        f"[{trace_path}] direct={len(direct)} immediate={len(immediate)} "
        f"collapsed={len(collapsed)} dropped_unusable={dropped_unusable} "
        f"internal_skipped={internal_seen}\n"
    )


if __name__ == "__main__":
    main()
