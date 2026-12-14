#!/usr/bin/env python3
"""Analyze a taaproxy proxy.log for the decode/reject measurement task.

Named-group parse of `cam: reject` / `cam: decode` / `pubframe` lines. Reports,
per distinct resource: reject-reason breakdown, the pos_w (float-155) trajectory,
whether the rejected buffer is the published camera with a matching projection,
and the last frame it decoded successfully.
"""
import re, sys, collections

LOG = sys.argv[1] if len(sys.argv) > 1 else "logs/proxy.log"

RE_REJECT = re.compile(
    r"cam: reject #(?P<n>\d+) res=(?P<res>0x[0-9a-f]+) len=(?P<len>\d+) type=(?P<type>\d+) "
    r"why=(?P<why>\w+) tol=(?P<tol>[\d.]+) pwdev=(?P<pwdev>\S+) nz=(?P<nz>\d+) wasdec=(?P<wasdec>\d+) "
    r"pubres=(?P<pubres>0x[0-9a-f]+) same=(?P<same>\w+) pubf=(?P<pubf>\d+) nxt=(?P<nxt>\d+) age=(?P<age>\d+) "
    r"pub=\((?P<pub>[^)]*)\) d=\((?P<d>[^)]*)\) pos_w=(?P<pos_w>\S+) f3=(?P<f3>\S+) f7=(?P<f7>\S+) "
    r"f15=(?P<f15>\S+) f11=(?P<f11>\S+) m00=(?P<m00>\S+) m11abs=(?P<m11abs>\S+) n3=(?P<n3>\S+)")
RE_DECODE = re.compile(r"cam: decode #(?P<n>\d+) res=(?P<res>0x[0-9a-f]+) len=(?P<len>\d+) type=(?P<type>\d+) now=(?P<now>\d+)")

by_res = collections.defaultdict(lambda: {"why": collections.Counter(), "pos_w": [], "first": None, "last": None})
last_decode_frame = {}
decode_lines = 0
reject_lines = 0

with open(LOG, "r", errors="replace") as fh:
    for line in fh:
        m = RE_REJECT.search(line)
        if m:
            reject_lines += 1
            res = m.group("res")
            d = by_res[res]
            d["why"][m.group("why")] += 1
            if d["first"] is None:
                d["first"] = m
            d["last"] = m
            if m.group("why") == "pos_w":
                try:
                    d["pos_w"].append(float(m.group("pos_w")))
                except ValueError:
                    pass
            continue
        m = RE_DECODE.search(line)
        if m:
            decode_lines += 1
            last_decode_frame[m.group("res")] = int(m.group("now"))

def fnum(s):
    try:
        return float(s)
    except ValueError:
        return None

print(f"total reject lines: {reject_lines}")
print(f"total decode lines: {decode_lines}")
print()

for res, d in sorted(by_res.items(), key=lambda kv: -sum(kv[1]["why"].values())):
    n = sum(d["why"].values())
    if n < 5:
        continue
    print(f"res={res}  rejects={n}  why={dict(d['why'])}")
    if d["pos_w"]:
        pw = d["pos_w"]
        print(f"   pos_w: first={pw[0]:.6f} last={pw[-1]:.6f} min={min(pw):.6f} max={max(pw):.6f} (n={len(pw)})")
    last = d["last"]
    print(f"   last: why={last.group('why')} pwdev={last.group('pwdev')} nz={last.group('nz')} wasdec={last.group('wasdec')} "
          f"pubres={last.group('pubres')} same={last.group('same')} pubf={last.group('pubf')} nxt={last.group('nxt')} age={last.group('age')}")
    print(f"      pos_w={last.group('pos_w')} f3={last.group('f3')} f7={last.group('f7')} f15={last.group('f15')} "
          f"f11={last.group('f11')} m00={last.group('m00')} m11abs={last.group('m11abs')} n3={last.group('n3')}")
    print(f"      pub(d/scalars)={last.group('pub')} d={last.group('d')}")
    if res in last_decode_frame:
        print(f"   last successful decode frame: {last_decode_frame[res]}")
    print()

print("=== camera resource 0x245816e4 detail ===")
c = by_res.get("0x245816e4")
if c:
    print(f"why breakdown: {dict(c['why'])}")
    if c["pos_w"]:
        pw = c["pos_w"]
        print(f"pos_w trajectory: first={pw[0]:.6f} last={pw[-1]:.6f} min={min(pw):.6f} max={max(pw):.6f}")
    if "0x245816e4" in last_decode_frame:
        print(f"last decode frame: {last_decode_frame['0x245816e4']}")
    last = c["last"]
    print(f"last reject: same={last.group('same')} pubres={last.group('pubres')} pos_w={last.group('pos_w')} pwdev={last.group('pwdev')}")
    print(f"   f3={last.group('f3')} f7={last.group('f7')} f15={last.group('f15')} f11={last.group('f11')} m00={last.group('m00')} m11abs={last.group('m11abs')}")