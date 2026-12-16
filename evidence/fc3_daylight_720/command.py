"""Request a command from the opt-in Present-side probe and save its response."""
from pathlib import Path
import sys
import time

import numpy as np
from PIL import Image


def main():
    workspace = Path(sys.argv[1])
    request = workspace / "command.txt"
    temporary = workspace / "command.pending"
    status = workspace / "status.txt"
    command = " ".join(sys.argv[2:])
    if request.exists():
        raise RuntimeError("A request is already pending")
    status.unlink(missing_ok=True)
    temporary.write_text(command, encoding="ascii")
    temporary.replace(request)
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if status.exists():
            try:
                result = status.read_text().strip()
            except PermissionError:
                result = ""
            if result:
                print(result)
                with (workspace / "transcript.txt").open("a", encoding="utf-8") as stream:
                    stream.write(f"{command} -> {result}\n")
                if result.startswith("snapshot="):
                    label = result.split("=", 1)[1]
                    bgra = np.fromfile(workspace / f"{label}.bgra", dtype=np.uint8).reshape((720, 1280, 4))
                    Image.fromarray(bgra[:, :, [2, 1, 0]]).save(workspace / f"{label}.png")
                return int(result.startswith("error:"))
        time.sleep(.05)
    raise TimeoutError(f"Probe did not respond to {command!r}")


if __name__ == "__main__":
    raise SystemExit(main())
