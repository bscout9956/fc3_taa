"""Read the DXVK on-screen HUD's FPS counter without a human watching.

The whole point is to make the framerate measurable by a script, so that an A/B
bisect of the proxy does not need the operator awake to read a number off the
screen. Screenshots the game window, crops the HUD block, OCRs it, and reports
the FPS samples over time.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect returns physical pixels, matching mss captures.
"""

from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes
import json
import re
import sys
import time
from datetime import datetime
from pathlib import Path

import mss
from PIL import Image, ImageOps
import pytesseract

user32 = ctypes.windll.user32


def _init_dpi_awareness() -> None:
    """Make this process DPI-aware so GetWindowRect returns physical pixels."""
    try:
        if user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except (AttributeError, OSError):
        pass
    try:
        user32.SetProcessDPIAware()
    except (AttributeError, OSError):
        pass


_init_dpi_awareness()

# The window title carries a typo ("Far Cryr 3"), so match a substring that is
# robust to it rather than the exact title.
DEFAULT_TITLE = "far cry"

FPS_RE = re.compile(r"FPS\s*[:\s]*([0-9]{1,3}(?:\.[0-9]+)?)", re.IGNORECASE)


class WinError(RuntimeError):
    pass


def _enum_windows(substr: str) -> list[tuple[int, str]]:
    found: list[tuple[int, str]] = []
    proc_t = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.wintypes.HWND, ctypes.wintypes.LPARAM)

    def cb(hwnd: int, _lparam: int) -> bool:
        n = user32.GetWindowTextLengthW(hwnd)
        if n > 0:
            buf = ctypes.create_unicode_buffer(n + 1)
            user32.GetWindowTextW(hwnd, buf, n + 1)
            if substr.lower() in buf.value.lower():
                found.append((hwnd, buf.value))
        return True

    user32.EnumWindows(proc_t(cb), 0)
    return found


def find_window(substr: str = DEFAULT_TITLE) -> tuple[int, str]:
    wins = _enum_windows(substr)
    if not wins:
        raise WinError(f"no window matching {substr!r}")
    # Prefer a visible window; the title bar alone is not enough to screenshot.
    for hwnd, title in wins:
        if user32.IsWindowVisible(hwnd):
            return hwnd, title
    return wins[0]


def window_rect(hwnd: int) -> tuple[int, int, int, int]:
    r = ctypes.wintypes.RECT()
    if not user32.GetWindowRect(hwnd, ctypes.byref(r)):
        raise WinError(f"GetWindowRect failed err={ctypes.get_last_error()}")
    return r.left, r.top, r.right, r.bottom


def grab(hwnd: int, box: tuple[int, int, int, int] | None = None) -> Image.Image:
    """Screenshot the window (or a sub-box of it) and return an RGB image."""
    l, t, r, b = window_rect(hwnd)
    if box is not None:
        bx, by, bw, bh = box
        l, t, r, b = l + bx, t + by, l + bx + bw, t + by + bh
    w, h = max(1, r - l), max(1, b - t)
    with mss.mss() as sct:
        shot = sct.grab({"left": l, "top": t, "width": w, "height": h})
    return Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")


def preprocess(img: Image.Image, scale: int = 3) -> Image.Image:
    """DXVK draws light text on a dark scene; tesseract wants dark on light."""
    g = ImageOps.grayscale(img)
    g = ImageOps.invert(g)
    if scale > 1:
        g = g.resize((g.width * scale, g.height * scale), Image.LANCZOS)
    return g


def read_fps(img: Image.Image, scale: int = 3) -> tuple[float | None, str]:
    proc = preprocess(img, scale)
    text = pytesseract.image_to_string(
        proc, config="--psm 6 -c tessedit_char_whitelist=0123456789.FPS:abcemnrycalodgikstuv "
    )
    m = FPS_RE.search(text.replace("\n", " ").replace("|", " "))
    if not m:
        return None, text.strip()
    try:
        return float(m.group(1)), text.strip()
    except ValueError:
        return None, text.strip()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--title", default=DEFAULT_TITLE)
    ap.add_argument("--duration", type=float, default=30.0, help="seconds to sample")
    ap.add_argument("--interval", type=float, default=1.0, help="seconds between samples")
    ap.add_argument("--warmup", type=float, default=0.0, help="seconds to wait before sampling")
    # HUD crop relative to the window's top-left, in pixels.
    ap.add_argument("--box", default="0,0,520,240", help="x,y,w,h of the HUD block")
    ap.add_argument("--scale", type=int, default=3)
    ap.add_argument("--calibrate", action="store_true", help="save one crop and OCR text, then exit")
    ap.add_argument("--out", default="", help="write JSON samples here")
    args = ap.parse_args()

    try:
        hwnd, title = find_window(args.title)
    except WinError as e:
        print(f"ERROR: {e}", file=sys.stderr)
        return 2
    print(f"window: hwnd={hwnd} title={title!r}")
    print(f"rect:   {window_rect(hwnd)}")

    bx, by, bw, bh = (int(v) for v in args.box.split(","))

    if args.calibrate:
        img = grab(hwnd, (bx, by, bw, bh))
        out = Path("calib_crop.png")
        img.save(out)
        fps, text = read_fps(img, args.scale)
        print(f"saved {out.resolve()}  size={img.size}")
        print(f"parsed FPS: {fps}")
        print("--- OCR text ---")
        print(text)
        return 0

    if args.warmup:
        time.sleep(args.warmup)

    samples: list[dict] = []
    t0 = time.time()
    n = 0
    while time.time() - t0 < args.duration:
        n += 1
        try:
            img = grab(hwnd, (bx, by, bw, bh))
            fps, text = read_fps(img, args.scale)
        except Exception as e:  # keep sampling through a transient failure
            fps, text = None, f"<error {e}>"
        rec = {"t": round(time.time() - t0, 3), "wall": datetime.now().isoformat(timespec="seconds"), "fps": fps}
        samples.append(rec)
        print(f"[{rec['t']:6.1f}s] fps={fps if fps is not None else '??'}", flush=True)
        if fps is None:
            print(f"           OCR said: {text[:120]!r}", flush=True)
        time.sleep(max(0.0, args.interval))

    good = [s["fps"] for s in samples if s["fps"] is not None]
    print(f"\nsampled {len(samples)}, parsed {len(good)}")
    if good:
        good_sorted = sorted(good)
        print(
            f"min={min(good):.1f} max={max(good):.1f} "
            f"mean={sum(good)/len(good):.1f} median={good_sorted[len(good)//2]:.1f}"
        )
    else:
        print("NO FPS PARSED — run with --calibrate to check the crop box")

    if args.out:
        Path(args.out).write_text(json.dumps(samples, indent=2))
        print(f"wrote {args.out}")
    return 0 if good else 1


if __name__ == "__main__":
    raise SystemExit(main())