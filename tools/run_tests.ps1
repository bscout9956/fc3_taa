# Single entry point for the FC3 TAA regression test suite.
#
#   pwsh -NoProfile -File tools/run_tests.ps1                 # everything (default)
#   pwsh -NoProfile -File tools/run_tests.ps1 -Part rust      # Rust tests only (fast, no game)
#   pwsh -NoProfile -File tools/run_tests.ps1 -Part live      # live-game tests only
#   pwsh -NoProfile -File tools/run_tests.ps1 -Part live -Areas showdepth,depthgate
#
# -Part rust runs `cargo test --release --target i686-pc-windows-msvc` (the pure logic:
# state classification, depth-gate verdict, jitter pattern, shared-section ABI,
# SHOWDEPTH label<->shader consistency). It needs no game and no GPU.
#
# -Part live runs tests/live_depth.py, which launches Far Cry 3 once and pins the depth
# surfaces on a real process. It requires Steam + Ubisoft Connect running and logged in,
# and no other farcry3_d3d11 instance already running.
#
# -Areas selects a comma-separated subset of the live areas:
#   state, cfg, resolve, depthgate, showdepth   (default: all)
#
# Exits 0 iff every selected part passes; non-zero otherwise. Individual parts are also
# runnable directly (cargo test in taaproxy/, or tests/live_depth.py --areas ...).
param(
    [ValidateSet("all", "rust", "live")]
    [string]$Part = "all",
    [string]$Areas = ""
)

$root = Split-Path -Parent $PSScriptRoot          # tools/ -> repo root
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
        Push-Location (Join-Path $root "taaproxy")
        cargo test --release --target i686-pc-windows-msvc
        Pop-Location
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