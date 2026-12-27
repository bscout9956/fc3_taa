# Ubisoft Connect "Re-enter your password" gate — automated clear

**Date:** 2026-12-27
**Tool:** `tools/input/ubi_login.py`

A launch can stall in front of a Ubisoft Connect **"Re-enter your password"** prompt when the
desktop session has expired (often overnight). Until it is cleared the game never starts, and
`logs/proxy.log` stays empty (it only appears once the game reaches D3D11 init), so the absence
of a log proves nothing about the launcher. This doc records how to clear the gate
automatically and the traps that cost real debugging time.

## The credential

The operator's password is a **generic** Windows Credential Manager entry named exactly
`ubiconnect` — *not* "ubisoft", "uplay", or anything else, so a grep on those terms reports it
missing when it is present. `cmdkey` lists it but never prints the secret. `ubi_login.py` reads
it with `CredReadW` and never prints or logs it.

## Usage

```bash
./harness/.venv/Scripts/python.exe tools/input/ubi_login.py            # fill the password field
./harness/.venv/Scripts/python.exe tools/input/ubi_login.py --paste    # fill via clipboard Ctrl+V
./harness/.venv/Scripts/python.exe tools/input/ubi_login.py --submit   # fill + click Log In
```

`--paste --submit` together does both. After a `--paste` run the clipboard still holds the
secret, so clear it (`OpenClipboard`/`EmptyClipboard`/`CloseClipboard`, or
`Set-Clipboard` with a non-null value).

## How it works

1. Read the `ubiconnect` credential.
2. Find the **visible** `Ubisoft Connect` dialog window (>400x300, so tiny helper windows are
   skipped).
3. Compute the password-field and Log In button centres as **fractions of the window rect**
   (`PW_FRAC`, `LOGIN_FRAC`), so the script survives the window moving. The fractions were
   measured from an 893x568 crop of the dialog; re-measure if the layout ever changes.
4. Force the dialog to the foreground (see traps), click the field, and type the secret with
   `KEYEVENTF_UNICODE`.

Verify by screenshot, not by reading the field: a filled password box shows a row of dots;
after Log In the window shows **FAR CRY 3 / "Synchronizing your Achievements with the cloud."**
and `farcry3_d3d11.exe` then appears in `tasklist`.

## Traps learned the hard way

These are the reasons the first several attempts silently did nothing.

- **`SetProcessDpiAwarenessContext` needs `ctypes.c_void_p(-4)`, not a bare `-4`.** A plain int
  does **not** apply, so the process stays DPI-unaware: `GetWindowRect`/`SetCursorPos` then land
  in a virtualized 2048x1152 space while `cap_rect`/`mss` capture the real 2560x1440, and every
  click misses. Sanity check: a correctly-aware process reports `GetSystemMetrics(0) == 2560`.
  Always set awareness **before** calling `find_dialog_hwnd`/`click` — importing the module and
  calling helpers directly skips `main()`, where awareness is set.
- **The `SendInput` `INPUT` struct must be 40 bytes.** The union must contain the largest member
  (`MOUSEINPUT`, 32 bytes). A `KEYBDINPUT`-only union is 32 bytes, and `SendInput` **silently
  rejects it (returns 0) and drops every keystroke** — the field looks focused (a caret appears)
  but no text ever lands. `ubi_login._key()` now raises if `SendInput` does not return 1. Mouse
  clicks were unaffected only because `click()` uses the legacy `mouse_event` API.
- **`mss`/`cap_rect` does not capture the mouse cursor.** The cursor never appears in
  screenshots; verify placement with `GetCursorPos`, not by looking.
- **`SetForegroundWindow` is denied from a background process.** Borrow the foreground thread's
  input queue: `AttachThreadInput(my_tid, fg_tid, True)` → `BringWindowToTop` →
  `SetForegroundWindow` → detach. `force_foreground()` returns whether `GetForegroundWindow`
  then equals the dialog.
- **Keyboard focus vs window foreground.** The dialog can be foreground while the CEF input is
  not focused; the click is what focuses the field. If typing lands nowhere, re-click the field
  first.
- **Do not run `main()` on import.** It is guarded by `if __name__ == "__main__"`, so helpers can
  be imported for diagnostics without side effects.

## After the gate clears

The game launches from the Ubisoft chain. If you started the launch with
`FC3_TAA_CONSOLE=1` (see `docs/CONSOLE.md`), the environment propagates down to
`farcry3_d3d11.exe`, so the proxy console is armed for that run. Confirm with two consecutive
matching `farcry3_d3d11.exe` pids, then `fc3_ctl.py enter`.

## Related

- `docs/CURRENT-ISSUES.md` — "The Ubisoft Connect login gate" (history; pre-automation the
  operator re-authenticated by hand).
- `docs/DPI_AWARENESS_FIXES.md` — the general DPI virtualization rules.
- `docs/CONTROL_HARNESS.md` — `fc3_ctl.py` launch/state contract.