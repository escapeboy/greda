#!/usr/bin/env python3
r"""Proves the collapse detectors actually fire (build-plan S4 correction #3):
  1. a dispatch chain deeper than max_chain (4) => the site is dropped_unusable,
     NOT collapsed to the too-deep target;
  2. a valid short chain => collapsed to the name-matched concrete;
  3. a site that resolves to two different targets across runs => unstable_dropped.

Run: python3 test_collapse.py   (exit 0 = all pass)
"""
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
DISP = os.path.join(HERE, "..", "dispatch-frames.json")
RW = os.path.join(HERE, "..", "name-rewrites.json")
FACADE = "Illuminate\\Support\\Facades\\Facade::__callStatic"


def entry(level, fn, name, file, line, arg0=None):
    cols = [str(level), str(fn), "0", "0.0", "0", name, "1", "", file, str(line)]
    if arg0 is not None:
        cols += ["1", f"'{arg0}'"]
    return "\t".join(cols)


def exit_(level, fn):
    return "\t".join([str(level), str(fn), "1", "0.0", "0"])


def write_trace(lines):
    fd, path = tempfile.mkstemp(suffix=".xt")
    os.write(fd, ("\n".join(lines) + "\n").encode())
    os.close(fd)
    return path


def run_collapse(path, corpus="t"):
    r = subprocess.run([sys.executable, os.path.join(HERE, "collapse_trace.py"),
                        path, corpus, "/app", DISP, RW],
                       capture_output=True, text=True)
    edges = [json.loads(l) for l in r.stdout.splitlines() if l.strip()]
    stats = {}
    for tok in r.stderr.split():
        if "=" in tok:
            k, v = tok.split("=", 1)
            if v.isdigit():
                stats[k] = int(v)
    return edges, stats


def check(name, cond):
    print(f"  [{'PASS' if cond else 'FAIL'}] {name}")
    return cond


def main():
    ok = True

    # 1. Deep chain (>4 dispatch frames) to a name-matching target => dropped.
    fn = iter(range(1000))
    lines = []
    for lv in range(1, 7):                 # 6 nested Facade::__callStatic('foo')
        lines.append(entry(lv, next(fn), FACADE, "/app/user.php", 1, arg0="foo"))
    lines.append(entry(7, next(fn), "Bar::foo", "/app/user.php", 1))  # target, 6 hops deep
    for lv in range(7, 0, -1):
        lines.append(exit_(lv, 0))
    edges, stats = run_collapse(write_trace(lines))
    outer_collapsed = [e for e in edges if e["kind"] == "collapsed" and e["caller_fqn"] == "{main}"]
    ok &= check("deep chain: dropped_unusable >= 1", stats.get("dropped_unusable", 0) >= 1)
    ok &= check("deep chain: outer site NOT collapsed to the >4-deep target",
                not any(e["callee_fqn"] == "Bar::foo" for e in outer_collapsed))

    # 2. Valid 1-hop chain => collapsed to the name-matched concrete.
    lines = [
        entry(1, 1, FACADE, "/app/user.php", 2, arg0="bar"),
        entry(2, 2, "Svc::bar", "/app/user.php", 2),
        exit_(2, 2), exit_(1, 1),
    ]
    edges, stats = run_collapse(write_trace(lines))
    ok &= check("valid chain: collapsed to Svc::bar",
                any(e["kind"] == "collapsed" and e["callee_fqn"] == "Svc::bar" for e in edges))

    # 3. Unstable across runs => consolidation drops the site.
    def collapsed_line(target):
        return json.dumps({"caller_fqn": "{main}", "callee_fqn": target,
                           "file": "a.php", "line": 5, "corpus": "t", "kind": "collapsed",
                           "via": "facade"})
    r1 = write_trace([collapsed_line("A::m")])
    r2 = write_trace([collapsed_line("B::m")])   # SAME site, different target
    out = tempfile.mkstemp(suffix=".jsonl")[1]
    res = subprocess.run([sys.executable, os.path.join(HERE, "consolidate_oracle.py"), out, r1, r2],
                         capture_output=True, text=True)
    cons = {}
    for tok in res.stderr.split():
        if "=" in tok:
            k, v = tok.split("=", 1)
            if v.isdigit():
                cons[k] = int(v)
    ok &= check("unstable site: unstable_dropped == 1", cons.get("unstable_dropped") == 1)
    ok &= check("unstable site: collapsed_stable == 0", cons.get("collapsed_stable") == 0)

    print("ALL PASS" if ok else "FAILURES")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
