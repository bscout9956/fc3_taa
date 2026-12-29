# Single entry point for the FC3 TAA regression test suite.
#
#   pwsh -NoProfile -File tools/build/run_tests.ps1                 # everything (default)
#   pwsh -NoProfile -File tools/build/run_tests.ps1 -Part rust      # Rust tests only (fast, no game)
#   pwsh -NoProfile -File tools/build/run_tests.ps1 -Part smoke     # proxy load/forward/hook chain (GPU, no game)
#   pwsh -NoProfile -File tools/build/run_tests.ps1 -Part live      # live-game tests only
#   pwsh -NoProfile -File tools/build/run_tests.ps1 -Part live -Areas showdepth,depthgate
#   pwsh -NoProfile -File tools/build/run_tests.ps1 -Help       # show this help
#
# -Part rust runs `cargo test --release --target i686-pc-windows-msvc` (the pure logic:
# state classification, depth-gate verdict, jitter pattern, shared-section ABI,
# SHOWDEPTH label<->shader consistency). It needs no game and no GPU. It also
# type-checks the tools workspace packages: probe bins for i686 (the repo-root
# .cargo/config.toml default) and fc3-shaderc explicitly for x86_64 (its harness
# ABI invariant — see below).
# Artifacts live in the repo-root target/ (workspace root).
#
# -Part smoke rebuilds the proxy (i686 release), deploys it as the single d3d11.dll
# the loader resolves (md5-verified; any stale dxgi.dll in tools/smoketest is removed —
# the proxy ships as one DLL now), rebuilds smoketest.exe, and runs it:
# LoadLibrary -> D3D11CreateDevice -> CreateDXGIFactory1 (through the real dxgi.dll,
# whose exports the proxy detours in-process) -> factory slot-10 CreateSwapChain ->
# Present, checking the proxy log for the hook chain. Needs a GPU, no game; run it
# with no game running — the game's proxy holds logs/proxy.log open.
#
# -Part live runs tests/live_depth.py, which launches Far Cry 3 once and pins the depth
# surfaces on a real process. It requires Steam + Ubisoft Connect running and logged in,
# and no other farcry3_d3d11 instance already running.
#
# -Areas selects a comma-separated subset of the live areas:
#   state, cfg, resolve, depthgate, showdepth   (default: all)
#
# Exits 0 iff every selected part passes; non-zero otherwise. Individual parts are also
# runnable directly (cargo test at the repo root, or tests/live_depth.py --areas ...).
param(
    [switch]$Help,
    [ValidateSet("all", "rust", "smoke", "live")]
    [string]$Part = "all",
    [string]$Areas = ""
)

if ($Help) {
    # The header comment block IS the usage text; print it verbatim.
    $selfPath = $PSCommandFile
    if (-not $selfPath) { $selfPath = $MyInvocation.MyCommand.Path }
    $lines = Get-Content $selfPath
    $end = 0
    while ($end -lt $lines.Count -and ($lines[$end] -like '#*' -or $lines[$end] -notmatch '\S')) { $end++ }
    Write-Output ($lines[0..($end - 1)] -join [Environment]::NewLine)
    exit 0
}

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # tools/build/ -> repo root
$py   = Join-Path $root "harness\.venv\Scripts\python.exe"
$fail = $false

function Run-Part([string]$name, [scriptblock]$block) {
    Write-Host ""
    Write-Host "=== $name ===" -ForegroundColor Cyan
    & $block
    if ($LASTEXITCODE -ne 0) {
        Write-Host "--- $name FAILED (exit $LASTEXITCODE)" -ForegroundColor Red
        $script:fail = $true
    } else {
        Write-Host "--- $name passed" -ForegroundColor Green
    }
}

if ($Part -eq "all" -or $Part -eq "rust") {
    Run-Part "rust (cargo test)" {
        Push-Location $root
        cargo test --release --target i686-pc-windows-msvc
        Pop-Location
    }
    Run-Part "rust (tools type-check)" {
        # Workspace membership check, split by target: the probe bins type-check for
        # their shipping target i686 (the repo-root .cargo/config.toml default), and
        # fc3-shaderc type-checks for x86_64 explicitly — the root default must not
        # apply to it (x86 stdcall arity risk; see tools/shaderc/src/lib.rs
        # "WHY A 64-BIT HOST"). taamod stays excluded here: its const ABI asserts pin
        # the 32-bit layout, and `cargo test` above already covers it for i686.
        Push-Location $root
        cargo check -p fc3-tools
        cargo check -p fc3-shaderc --target x86_64-pc-windows-msvc
        Pop-Location
    }
}

if ($Part -eq "all" -or $Part -eq "smoke") {
    Run-Part "smoke (proxy load/forward/hook chain)" {
        # Fresh release build deployed as the single d3d11.dll, md5-verified
        # (AGENTS.md: never trust a binary's age). A stale dxgi.dll beside the
        # smoketest would shadow the real system DXGI and split the hook chain,
        # so it is removed every run.
        Push-Location $root
        cargo build --release --target i686-pc-windows-msvc
        Pop-Location
        if ($LASTEXITCODE -ne 0) {
            Write-Host "--- cargo build FAILED (exit $LASTEXITCODE)" -ForegroundColor Red
            $script:fail = $true
            return
        }

        $built = Join-Path $root "target\i686-pc-windows-msvc\release\taamod.dll"
        $bin   = Join-Path $root "tools\smoketest"
        New-Item -ItemType Directory -Path $bin -Force | Out-Null
        Copy-Item $built (Join-Path $bin "d3d11.dll") -Force
        Remove-Item (Join-Path $bin "dxgi.dll") -Force -ErrorAction SilentlyContinue
        $h  = (Get-FileHash $built -Algorithm MD5).Hash
        $h1 = (Get-FileHash (Join-Path $bin "d3d11.dll") -Algorithm MD5).Hash
        if ($h -ne $h1) {
            Write-Host "deploy md5 mismatch: built=$h d3d11=$h1" -ForegroundColor Red
            $script:fail = $true
            return
        }

        # Built from tools/probe_bins via cargo so its .cargo/config.toml applies
        # the i686 crt-static flags (same as the old rustc invocation).
        Push-Location (Join-Path $root "tools\probe_bins")
        cargo build --release --target i686-pc-windows-msvc --bin smoketest
        Pop-Location
        if ($LASTEXITCODE -ne 0) {
            Write-Host "--- cargo build smoketest FAILED (exit $LASTEXITCODE)" -ForegroundColor Red
            $script:fail = $true
            return
        }
        $smokeBuilt = Join-Path $root "target\i686-pc-windows-msvc\release\smoketest.exe"
        # Canonical runtime location: tools/smoketest\smoketest.exe, next to the proxy
        # DLLs it loads. A stale copy here once reported a false PASS from a previous
        # run's log hits; deploy every run and md5-verify so exactly one exe exists.
        $smokeExe = Join-Path $bin "smoketest.exe"
        Copy-Item $smokeBuilt $smokeExe -Force
        $hb = (Get-FileHash $smokeBuilt -Algorithm MD5).Hash
        $hd = (Get-FileHash $smokeExe -Algorithm MD5).Hash
        if ($hb -ne $hd) {
            Write-Host "smoketest deploy md5 mismatch: built=$hb deployed=$hd" -ForegroundColor Red
            $script:fail = $true
            return
        }

        # Run from tools/smoketest: LoadLibraryA("d3d11.dll") must resolve to the
        # proxy copy there, not the system DLL. smoketest rotates proxy.log itself.
        Push-Location $bin
        & $smokeExe
        $smokeExit = $LASTEXITCODE
        Pop-Location
        if ($smokeExit -ne 0) {
            Write-Host "--- smoketest FAILED (exit $smokeExit)" -ForegroundColor Red
            $script:fail = $true
            return
        }
    }
}

if ($Part -eq "all" -or $Part -eq "live") {
    $liveArgs = @((Join-Path $root "tests\live_depth.py"))
    if ($Areas -ne "") {
        $liveArgs += @("--areas", $Areas)
    }
    Run-Part "live (game depth surfaces)" {
        & $py @liveArgs
    }
}

Write-Host ""
if ($fail) {
    Write-Host "SUITE FAILED" -ForegroundColor Red
    exit 1
}
Write-Host "SUITE PASSED" -ForegroundColor Green
exit 0