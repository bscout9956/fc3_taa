# tools/smoketest/

Canonical deploy + smoke-run location for the proxy DLL. Kept in git (via this
file) so a fresh clone has the directory; its contents are build artifacts and
are gitignored.

- `d3d11.dll` — the deployed proxy (built by `tools/build/build.ps1`, md5-verified
  against the fresh build; any stale `dxgi.dll` here is removed — the mod ships as
  one DLL).
- `smoketest.exe` — the loader probe built from `tools/probe_bins/smoketest.rs`;
  `tools/build/run_tests.ps1 -Part smoke` deploys and runs it from this directory
  so `LoadLibraryA("d3d11.dll")` resolves to the proxy copy, not the system DLL.

Both scripts create the directory if missing. Run the smoke part with no game
running (the game holds `logs/proxy.log` open).