"""Focus-guaranteed camera steps for the parallax test.

look_around.py only calls SetForegroundWindow, which silently returns 0 when
AttachThreadInput is refused (CURRENT-ISSUES.md §14/§10.6); fc3_ctl.focus() does
the ALT tap and verifies GetForegroundWindow before returning. Run 20 lost the
"rotate back" and "walk" steps exactly that way: B and D came out identical.

Usage:
  cam_probe.py <pid> rotate <dx> <steps>   # relative mouse, focused
  cam_probe.py <pid> hold  <key> <ms>      # held key, focused
  cam_probe.py <pid> still  <seconds>
"""

import os
import sys
import time

_HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, _HERE)
sys.path.insert(0, os.path.join(_HERE, ".."))
import fc3_ctl  # noqa: E402  (tools/ root)
import look_around as la  # noqa: E402  (sibling)


def main() -> int:
    pid = int(sys.argv[1])
    cmd = sys.argv[2]
    hwnd = fc3_ctl.focus(pid)
    if hwnd == 0:
        print("focus failed")
        return 3
    if cmd == "rotate":
        dx, steps = int(sys.argv[3]), int(sys.argv[4])
        for _ in range(steps):
            la.mouse_move(dx, 0)
            time.sleep(0.045)
    elif cmd == "hold":
        key, ms = sys.argv[3], int(sys.argv[4])
        vk = {"w": 0x57, "a": 0x41, "s": 0x53, "d": 0x44}[key]
        # VK *and* scancode: a VK-only SendInput is a coin flip through the game's
        # raw-input path (AGENTS.md); fc3_ctl.press_key is the verified path.
        fc3_ctl.press_key(vk, fc3_ctl.SCANS[vk], ms)
    elif cmd == "still":
        time.sleep(float(sys.argv[3]))
    else:
        print(__doc__)
        return 1
    print(f"ok {cmd}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())