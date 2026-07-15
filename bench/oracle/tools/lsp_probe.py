#!/usr/bin/env python3
r"""Raw-wire LSP probe (S4 P0 diagnosis, H1/H3). Spins up `intelephense --stdio`,
initializes on a corpus root, waits for indexingEnded (warm index — H3), opens a
file, and sends textDocument/{definition,typeDefinition,hover} at a position.
Prints the raw JSON responses so we can see EXACTLY what intelephense returns at a
facade call site — not what Greda's pipeline does with it.

Usage: lsp_probe.py <corpus-root> <rel-file> <line-1based> <col-0based> [label]
"""
import json
import os
import subprocess
import sys
import threading
import time

def main():
    root, rel, line1, col0 = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    label = sys.argv[5] if len(sys.argv) > 5 else ""
    root = os.path.abspath(root)
    path = os.path.join(root, rel)
    uri = "file://" + path
    root_uri = "file://" + root

    proc = subprocess.Popen(["intelephense", "--stdio"], stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, bufsize=0)

    lock = threading.Lock()
    responses = {}
    notifications = []
    indexing_done = threading.Event()

    def reader():
        buf = b""
        while True:
            chunk = proc.stdout.read(1)
            if not chunk:
                break
            buf += chunk
            while b"\r\n\r\n" in buf:
                header, rest = buf.split(b"\r\n\r\n", 1)
                length = 0
                for h in header.split(b"\r\n"):
                    if h.lower().startswith(b"content-length:"):
                        length = int(h.split(b":", 1)[1])
                if len(rest) < length:
                    break
                body, buf = rest[:length], rest[length:]
                try:
                    msg = json.loads(body)
                except Exception:
                    continue
                if "id" in msg and ("result" in msg or "error" in msg):
                    with lock:
                        responses[msg["id"]] = msg
                elif msg.get("method") == "indexingEnded" or \
                     (msg.get("method") == "$/progress" and "End" in json.dumps(msg)):
                    indexing_done.set()
                elif "method" in msg:
                    notifications.append(msg.get("method"))

    threading.Thread(target=reader, daemon=True).start()

    def send(msg):
        data = json.dumps(msg).encode()
        proc.stdin.write(b"Content-Length: %d\r\n\r\n%s" % (len(data), data))
        proc.stdin.flush()

    def request(rid, method, params):
        send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        for _ in range(600):
            with lock:
                if rid in responses:
                    return responses[rid]
            time.sleep(0.05)
        return {"error": "timeout"}

    request(1, "initialize", {
        "processId": os.getpid(),
        "rootUri": root_uri,
        "capabilities": {"textDocument": {
            "definition": {}, "typeDefinition": {}, "hover": {}}},
        "initializationOptions": {"storagePath": "/tmp/intelephense-probe"},
    })
    send({"jsonrpc": "2.0", "method": "initialized", "params": {}})

    # Wait for the workspace index to warm (H3). intelephense emits indexingEnded.
    indexing_done.wait(timeout=90)
    time.sleep(2)  # small settle after index

    with open(path, encoding="utf-8", errors="replace") as fh:
        text = fh.read()
    send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "php", "version": 1, "text": text}}})
    time.sleep(1.5)

    pos = {"line": line1 - 1, "character": col0}
    src_line = text.splitlines()[line1 - 1] if line1 - 1 < len(text.splitlines()) else "?"
    print(f"### PROBE {label}: {rel}:{line1}:{col0}")
    print(f"### line: {src_line.strip()}")
    print(f"### token at col: {repr(src_line[col0:col0+12]) if col0 < len(src_line) else '?'}")
    print(f"### indexingEnded seen: {indexing_done.is_set()}")

    for rid, method in [(10, "textDocument/definition"),
                        (11, "textDocument/typeDefinition"),
                        (12, "textDocument/hover")]:
        params = {"textDocument": {"uri": uri}, "position": pos}
        print(f"\n=== {method} ===")
        print("REQUEST : " + json.dumps({"method": method, "params": params}))
        r = request(rid, method, params)
        print("RESPONSE: " + json.dumps(r.get("result", r.get("error")), indent=2)[:2000])

    send({"jsonrpc": "2.0", "id": 99, "method": "shutdown", "params": None})
    time.sleep(0.3)
    proc.terminate()


if __name__ == "__main__":
    main()
