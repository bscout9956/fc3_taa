#!/usr/bin/env python3
"""One-shot REA MCP stdio client: handshake, list tools, optionally call one.

Usage:
  rea_mcp_once.py list                     -> print tool names
  rea_mcp_once.py call <tool> <json-args>  -> call tool, print result

The MCP session dies with this process, so anything stateful must go through
the mailbox daemon (rea_mcp_daemon.py) instead.
"""
import json
import shutil
import subprocess
import sys
import threading
import queue

NPX = shutil.which("npx") or "npx.cmd"
CMD = [NPX, "-y", "rea-agents@latest", "--mcp"]


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "list"
    p = subprocess.Popen(
        CMD,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    )
    q = queue.Queue()

    def reader():
        while True:
            line = p.stdout.readline()
            if not line:
                q.put(None)
                return
            q.put(line)

    threading.Thread(target=reader, daemon=True).start()

    def send(obj):
        p.stdin.write((json.dumps(obj) + "\n").encode())
        p.stdin.flush()

    def recv(expect_id, timeout=120):
        import time
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                line = q.get(timeout=max(0.1, deadline - time.time()))
            except queue.Empty:
                return None
            if line is None:
                return None
            try:
                msg = json.loads(line)
            except Exception:
                continue
            if msg.get("id") == expect_id:
                return msg
        return None

    send({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "kimi-code-bridge", "version": "0.1"},
        },
    })
    init = recv(1)
    if init is None:
        print("initialize timed out")
        p.kill()
        return 1
    print("server:", json.dumps(init.get("result", {}).get("serverInfo", {})))
    send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    if mode == "list":
        send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        resp = recv(2)
        tools = resp.get("result", {}).get("tools", []) if resp else []
        for t in tools:
            print(f"{t['name']}: {t.get('description', '')[:110]}")
        print(f"({len(tools)} tools)")
    elif mode == "call":
        tool = sys.argv[2]
        args = json.loads(sys.argv[3]) if len(sys.argv) > 3 else {}
        send({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
              "params": {"name": tool, "arguments": args}})
        resp = recv(3, timeout=3600)
        if resp is None:
            print("call timed out")
        else:
            out = json.dumps(resp, indent=1)
            print(out[:20000])
    p.kill()
    return 0


if __name__ == "__main__":
    sys.exit(main())