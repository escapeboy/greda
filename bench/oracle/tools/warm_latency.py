#!/usr/bin/env python3
"""Warm (in-process) query-latency probe for upstream codebase-memory-mcp.

The S-1 baseline's cold-start number (p50 238ms) is dominated by binary-load +
db-open because the CLI spawns a fresh process per call. The fair comparison to
Greda's in-process p99 (81us) is a WARM measure: one long-lived process, DB open,
repeated queries. We drive the stdio MCP server (newline-delimited JSON-RPC) and
time each tools/call round-trip. This still crosses a pipe, so it is an UPPER bound
on upstream's true in-process query time (README claims <1ms structural queries).

Usage: warm_latency.py <binary> <project_name> [iterations]
The project must already be indexed in the upstream store (~/.cache/...).
"""
import json
import subprocess
import sys
import time


def main() -> int:
    binary = sys.argv[1]
    project = sys.argv[2]
    iters = int(sys.argv[3]) if len(sys.argv) > 3 else 300

    proc = subprocess.Popen(
        [binary],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        bufsize=1,
    )
    assert proc.stdin and proc.stdout

    def send(obj):
        proc.stdin.write(json.dumps(obj) + "\n")
        proc.stdin.flush()

    def recv():
        # Skip any non-JSON framing lines; return the first parseable JSON object.
        while True:
            line = proc.stdout.readline()
            if not line:
                return None
            line = line.strip()
            if not line:
                continue
            if line.startswith("Content-Length:"):
                # LSP framing: consume blank line then the body.
                proc.stdout.readline()
                line = proc.stdout.readline().strip()
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue

    send({"jsonrpc": "2.0", "id": 1, "method": "initialize",
          "params": {"protocolVersion": "2024-11-05", "capabilities": {},
                     "clientInfo": {"name": "warm-latency", "version": "0"}}})
    init = recv()
    if init is None:
        print("no initialize response", file=sys.stderr)
        return 1
    send({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})

    # A cheap, representative structural query: search_graph for a common name
    # pattern in the indexed project. Warm up first (JIT caches, page-ins).
    def call(rid):
        send({"jsonrpc": "2.0", "id": rid, "method": "tools/call",
              "params": {"name": "search_graph",
                         "arguments": {"project": project,
                                       "name_pattern": ".*index.*", "limit": 20}}})
        return recv()

    for _ in range(20):  # warmup
        call(1000)

    lat = []
    for i in range(iters):
        t0 = time.perf_counter()
        r = call(2000 + i)
        dt = (time.perf_counter() - t0) * 1000.0  # ms
        if r is not None:
            lat.append(dt)

    proc.stdin.close()
    proc.terminate()

    if not lat:
        print("no successful queries", file=sys.stderr)
        return 1
    lat.sort()
    n = len(lat)

    def pct(p):
        return lat[min(n - 1, int(p * n))]

    out = {
        "project": project,
        "iterations": n,
        "warm_p50_ms": round(pct(0.50), 3),
        "warm_p90_ms": round(pct(0.90), 3),
        "warm_p99_ms": round(pct(0.99), 3),
        "warm_min_ms": round(lat[0], 3),
        "note": "warm in-process (long-lived server), one query per round-trip over "
                "a stdio pipe. Upper bound on upstream's true in-process query time; "
                "README claims <1ms structural queries. Compare to Greda in-process "
                "p99 81us — this includes MCP/JSON/pipe framing Greda's number omits.",
    }
    print(json.dumps(out, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
