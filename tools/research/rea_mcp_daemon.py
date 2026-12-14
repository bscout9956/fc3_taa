#!/usr/bin/env python3
"""Persistent REA MCP session with a file mailbox.

One Ghidra import/analysis serves every query in the session; the CLI re-imports
per command, so this daemon exists to amortize that cost.

Mailbox: tools/rea_mbox/
  cmd_NNNN.json   {"tool": "<mcp tool>", "args": {...}, "timeout": 3600}
                  -> daemon unlinks it when claimed
  out_NNNN.json   {"ok": true, "tool": ..., "result": <mcp result>} or
                  {"ok": false, "error": "..."}
  daemon.log      activity log

Special tool: "exit" shuts the daemon down.
"""
import json
import os
import queue
import shutil
import subprocess
import sys
import threading
import time

NPX = shutil.which("npx") or "npx.cmd"
MBOX = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "rea_mbox")
MBOX = os.path.normpath(MBOX)
LOG = os.path.join(MBOX, "daemon.log")


def log(msg):
    line = "%s %s" % (time.strftime("%H:%M:%S"), msg)
    with open(LOG, "a") as f:
        f.write(line + "\n")


def main():
    os.makedirs(MBOX, exist_ok=True)
    log("daemon starting")
    p = subprocess.Popen(
        [NPX, "-y", "rea-agents@latest", "--mcp"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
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

    def recv(expect_id, timeout):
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
        "params": {"protocolVersion": "2024-11-05", "capabilities": {},
                   "clientInfo": {"name": "kimi-code-bridge", "version": "0.1"}},
    })
    init = recv(1, 120)
    if init is None:
        log("initialize timed out; aborting")
        p.kill()
        return 1
    log("server %s" % json.dumps(init.get("result", {}).get("serverInfo", {})))
    send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    next_id = 1

    def process(cmdfile, cmd):
        nonlocal next_id
        tool = cmd.get("tool", "")
        args = cmd.get("args", {})
        timeout = cmd.get("timeout", 600)
        if tool == "exit":
            log("exit requested")
            send({"jsonrpc": "2.0", "method": "shutdown"})
            p.kill()
            os._exit(0)
        next_id += 1
        rid = next_id
        log("call #%d %s %s" % (rid, tool, json.dumps(args)[:200]))
        t0 = time.time()
        send({"jsonrpc": "2.0", "id": rid, "method": "tools/call",
              "params": {"name": tool, "arguments": args}})
        resp = recv(rid, timeout)
        dt = time.time() - t0
        base = cmdfile.rsplit(".", 1)[0]
        outfile = base.replace("cmd_", "out_", 1) + ".json"
        if resp is None:
            log("call #%d TIMED OUT after %.0fs" % (rid, dt))
            with open(outfile, "w") as f:
                json.dump({"ok": False, "tool": tool,
                           "error": "timeout after %ds" % timeout}, f)
        else:
            result = resp.get("result")
            err = resp.get("error")
            log("call #%d done in %.1fs error=%s" % (rid, dt, bool(err)))
            with open(outfile, "w") as f:
                if err:
                    json.dump({"ok": False, "tool": tool, "error": err}, f)
                else:
                    # unwrap MCP content: [{"type":"text","text":...}]
                    texts = []
                    for c in (result or {}).get("content", []):
                        if c.get("type") == "text":
                            texts.append(c.get("text", ""))
                    payload = texts[0] if len(texts) == 1 else texts
                    try:
                        payload = json.loads(payload)
                    except Exception:
                        pass
                    json.dump({"ok": not (result or {}).get("isError", False),
                               "tool": tool, "seconds": round(dt, 1),
                               "result": payload}, f)

    log("ready")
    while True:
        cmds = sorted(f for f in os.listdir(MBOX) if f.startswith("cmd_") and f.endswith(".json"))
        for c in cmds:
            path = os.path.join(MBOX, c)
            try:
                with open(path) as f:
                    cmd = json.load(f)
                os.unlink(path)  # claim
            except (OSError, ValueError):
                continue
            process(path, cmd)
        time.sleep(0.4)


if __name__ == "__main__":
    sys.exit(main())