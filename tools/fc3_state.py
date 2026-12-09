"""fc3_state.py — game-state detection for FC3, from RE-derived engine signals.

Signal (INPUT_INVENTORY.md, "Runtime probe baseline"): the engine registers each
state-class name object lazily, on first use. Verified on pid 14204 (2026-12-09):

  main menu : pause == 0, endofgame == 0,   mainmenu/inprogress/gameload registered
  in-game   : endofgame registered,         pause still 0 until the pause menu opens
  paused    : pause menu registered on first Esc -- one-way, so it records "pause has
              been opened", not "currently paused"

Registration is one-way: once a query has run, the name object stays filled for the
life of the process. That makes "endofgame registered" a menu-vs-game discriminator
that needs no vision and no hooks -- a plain read of FC3_d3d11.dll .data. Current
pause state is NOT distinguishable with this signal; the nearest .data words around
the name objects do not toggle across a pause/resume (evidence/sp_pause_dump.json).

Usage: fc3_state.py <pid>          # print classification + raw globals
"""

import ctypes
import sys

kernel32 = ctypes.windll.kernel32

# Ghidra addresses (image base 0x10000000) of the static name objects.
NAME_MAINMENU = 0x1287EE5C    # CGRQueryIsGameInMainMenu
NAME_INPROGRESS = 0x1287EF58  # CGRQueryIsGameInProgress
NAME_GAMELOAD = 0x12887768    # CFCXGRStateGameLoad
NAME_PAUSE = 0x1288BED0       # CFCXGRStatePause
NAME_ENDOFGAME = 0x12889034   # CFCXGRStateEndOfGame

STATE_UNKNOWN = 0
STATE_MAIN_MENU = 1
STATE_IN_GAME = 3
STATE_PAUSED = 4
NAMES = {0: "unknown", 1: "main-menu", 2: "loading", 3: "in-game", 4: "paused"}


def module_base(pid: int) -> int:
    psapi = ctypes.windll.psapi
    h = kernel32.OpenProcess(0x0400 | 0x0010, False, pid)
    if not h:
        return 0
    mods = (ctypes.c_void_p * 1024)()
    cb = ctypes.c_ulong()
    base = 0
    if psapi.EnumProcessModulesEx(h, mods, ctypes.sizeof(mods), ctypes.byref(cb), 0x03):
        count = cb.value // ctypes.sizeof(ctypes.c_void_p)
        buf = ctypes.create_unicode_buffer(512)
        for i in range(count):
            if psapi.GetModuleBaseNameW(h, mods[i], buf, 512):
                if buf.value.lower() == "fc3_d3d11.dll":
                    base = mods[i]
                    break
    kernel32.CloseHandle(h)
    return base


def read_u32(h, addr):
    buf = ctypes.c_uint32()
    got = ctypes.c_size_t()
    if kernel32.ReadProcessMemory(h, ctypes.c_void_p(addr), ctypes.byref(buf), 4,
                                  ctypes.byref(got)) and got.value == 4:
        return buf.value
    return None


def read_names(pid: int):
    """Return {name: value-or-None} for the five state name objects."""
    base = module_base(pid)
    if not base:
        return None
    h = kernel32.OpenProcess(0x0010 | 0x0400, False, pid)
    if not h:
        return None
    out = {}
    try:
        for nm, gaddr in (("mainmenu", NAME_MAINMENU), ("inprogress", NAME_INPROGRESS),
                          ("gameload", NAME_GAMELOAD), ("pause", NAME_PAUSE),
                          ("endofgame", NAME_ENDOFGAME)):
            out[nm] = read_u32(h, base + (gaddr - 0x10000000))
    finally:
        kernel32.CloseHandle(h)
    return out


def classify(names):
    """Map raw name-object registration to a state.

    Verified 2026-12-09 on pid 14204 (menu and in-game probes, evidence/sp_*.json):
      main menu : endofgame == 0, mainmenu registered
      in-game   : endofgame registered (pause still 0 until the pause menu is opened)
    The signal is one-way: registration never un-registers, so `pause != 0` means
    "the pause menu has been opened at least once", NOT "currently paused". Current
    pause state is not distinguishable with this signal (see INPUT_INVENTORY.md).
    """
    if names is None:
        return STATE_UNKNOWN
    if names.get("endofgame"):
        return STATE_IN_GAME
    if names.get("mainmenu"):
        return STATE_MAIN_MENU
    return STATE_UNKNOWN


def pause_seen(names):
    """True once the pause menu has been opened at least once this process."""
    return bool(names and names.get("pause"))


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 1
    names = read_names(int(sys.argv[1]))
    if names is None:
        print("FC3_d3d11.dll not loaded / process not readable")
        return 2
    for k, v in names.items():
        print(f"  {k}: {v if v is None else hex(v)}")
    st = classify(names)
    print(f"state={NAMES[st]}")
    return 0 if st != STATE_UNKNOWN else 2


if __name__ == "__main__":
    raise SystemExit(main())