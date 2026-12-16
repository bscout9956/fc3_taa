"""Match a saved FC3 camera's heading using the normal input harness."""
import argparse
import ast
import ctypes
import math
from pathlib import Path
import struct
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools"))
from fc3_ctl import Section


def angles(back):
    x, y, z = back
    scale = math.sqrt(x*x + y*y + z*z)
    return math.degrees(math.atan2(x, y)), math.degrees(math.asin(-z / scale))


def pose(section):
    for _ in range(50):
        raw = ctypes.string_at(section.p, 72)
        sequence, valid, *words = struct.unpack("<II16f", raw)
        if valid and not sequence & 1 and sequence == section.view[0]:
            return angles(words[10:13]), words[13:16]
        time.sleep(.01)
    raise RuntimeError("No consistent camera pose")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("pid", type=int)
    parser.add_argument("reference", type=Path)
    parser.add_argument("--position-tolerance", type=float, default=4)
    args = parser.parse_args()
    saved = ast.literal_eval(args.reference.read_text().split(" inv_view=")[1])
    target = angles([row[2] for row in saved[:3]])
    position = [row[3] for row in saved[:3]]
    section = Section()
    for step in range(16):
        (yaw, pitch), point = pose(section)
        dyaw = math.remainder(target[0] - yaw, 360)
        dpitch = target[1] - pitch
        distance = math.dist(point, position)
        if distance > args.position_tolerance:
            raise RuntimeError(f"Camera is {distance:.2f} units from the captured roof view")
        print(f"{step}: position delta={distance:.3f}, yaw delta={dyaw:.3f}, pitch delta={dpitch:.3f}", flush=True)
        if abs(dyaw) < .18 and abs(dpitch) < .18:
            return
        dx = max(-80, min(80, round(dyaw / .16272)))
        dy = max(-80, min(80, round(-dpitch / .16272)))
        subprocess.run([sys.executable, str(REPO / "tools" / "fc3_ctl.py"), "look", str(args.pid),
                        str(dx), str(dy)], check=True)
        time.sleep(.3)
    raise RuntimeError("Camera did not converge on the saved heading")


if __name__ == "__main__":
    main()
