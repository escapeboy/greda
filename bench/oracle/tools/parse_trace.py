#!/usr/bin/env python3
r"""Parse an xdebug trace_format=1 (computerized, format 4) file into executed
call edges.

Record layout for a function ENTRY (record type '0'), tab-separated:
  [0] level (call depth)
  [1] function number (global counter)
  [2] '0'  -> entry   ('1' -> exit,  'R' -> return value)
  [3] time index
  [4] memory
  [5] function name   (Ns\Class->method | Ns\Class::method | Ns\func | builtin)
  [6] user-defined(1) / internal(0)
  [7] include/require filename (only for include/require/eval; else empty)
  [8] filename where the CALL was made  == the caller's file
  [9] line number of the call site

Caller reconstruction: we maintain a stack keyed by level. On an entry at level
L, the caller is whatever frame currently sits at level L-1. The name xdebug
records for '->' / '::' is the RUNTIME class of the receiver, i.e. the method
that actually executed -- unfakeable ground truth.

Usage: parse_trace.py <trace.xt> <corpus-label> <mount-prefix> >> out.jsonl
Emits deduped JSON lines; prints a summary to stderr.
"""
import json
import sys

# Scaffolding namespaces that are test-runner / autoloader plumbing, not the
# corpus under test. Dropped from the oracle (documented in README.md).
DROP_PREFIXES = (
    "PHPUnit\\", "SebastianBergmann\\", "Composer\\Autoload\\",
    "Composer\\", "PharIo\\", "DeepCopy\\", "Doctrine\\Deprecations\\",
    "PHPStan\\", "Mockery\\Loader\\",
)
INCLUDE_NAMES = {"include", "require", "include_once", "require_once", "eval"}


def normalize(name: str) -> str:
    # method calls: unify instance (->) and static (::) render to '::'
    return name.replace("->", "::")


def dropped(name: str) -> bool:
    return any(name.startswith(p) for p in DROP_PREFIXES)


def main() -> None:
    trace_path, corpus, prefix = sys.argv[1], sys.argv[2], sys.argv[3]
    if not prefix.endswith("/"):
        prefix += "/"

    stack: dict[int, str] = {}
    edges: set[tuple[str, str, str, int]] = set()
    callees: set[str] = set()
    callsites: set[tuple[str, int]] = set()
    internal_seen = 0

    with open(trace_path, "r", errors="replace") as fh:
        for line in fh:
            f = line.rstrip("\n").split("\t")
            if len(f) < 3:
                continue
            rtype = f[2]
            try:
                level = int(f[0])
            except ValueError:
                continue  # header / non-record line

            if rtype == "0":
                if len(f) < 10:
                    # entry rows always have >=10 cols; guard against truncation
                    continue
                name = f[5]
                userdef = f[6]
                caller_file = f[8]
                # push this frame so deeper calls can see it as their caller
                caller = stack.get(level - 1)
                stack[level] = normalize(name)
                # drop deeper stale frames if any
                for k in [x for x in stack if x > level]:
                    del stack[k]

                if userdef != "1":
                    internal_seen += 1
                    continue
                if name in INCLUDE_NAMES or dropped(name):
                    continue
                if caller is None or caller == "{main}":
                    caller_fqn = "{main}"
                elif dropped(caller.replace("::", "->")) or dropped(caller):
                    continue
                else:
                    caller_fqn = caller

                if not caller_file.startswith(prefix):
                    continue  # call made from outside the mounted corpus
                rel = caller_file[len(prefix):]
                try:
                    line_no = int(f[9])
                except ValueError:
                    continue

                callee_fqn = normalize(name)
                edges.add((caller_fqn, callee_fqn, rel, line_no))
                callees.add(callee_fqn)
                callsites.add((rel, line_no))

            elif rtype == "1":
                stack.pop(level, None)

    out = sys.stdout
    for caller_fqn, callee_fqn, rel, line_no in sorted(edges):
        out.write(json.dumps({
            "caller_fqn": caller_fqn,
            "callee_fqn": callee_fqn,
            "file": rel,
            "line": line_no,
            "corpus": corpus,
        }, ensure_ascii=False) + "\n")

    sys.stderr.write(
        f"[{trace_path}] edges={len(edges)} distinct_callees={len(callees)} "
        f"distinct_callsites={len(callsites)} internal_calls_skipped={internal_seen}\n"
    )


if __name__ == "__main__":
    main()
