# Launch FC3 (DX11 exe) through the TAA proxy.
#
# This script used to carry ~20 diagnostic switches. They are all HUD controls now:
# open the HUD in game with F10 and every one of them is a live widget, written to the
# shared settings section both proxy images read. Keeping them here as well would mean
# two ways to set the same knob, and a run launched with a stale switch would not be
# reproducible from the log.
#
# What stays is only what genuinely cannot be changed at runtime:
#
#   -NoHooks / -SkipHooks   hooks are installed once, at load. There is no path back.
#   -Help                   show this help.
#
# Switch inventory (each declaration carries a longer comment):
#   -Exe / -WorkDir         game binary and working directory
#   -Measure                camera-decode measurement mode (env-armed, unattended)
#   -Showdepth              show-depth mode for the run (enables resolve)
#   -Hudtest                force the diagnostics HUD open at load
#   -Crashlog               FC3_TAA_CRASHLOG=1 crash trace (pair with a -Diagnostic build)
#   -Diag                   FC3_TAA_DIAG=1 diagnostics logging (B_DIAG-gated bookkeeping)
#   -Depthsel               FC3_TAA_DEPTHSEL=1 stage-5 depth selector (PublishedDepthSlot
#                           boundary; enables resolve like -Showdepth)
#   -Validate               FC3_TAA_VALIDATE=1 stage-6 async validation (staging ring +
#                           contract S/C/I ingestion at Present; enables resolve, and
#                           should be paired with -Depthsel since captures only flow in
#                           normal mode with the selector active)
#
# Every FC3_TAA_* diagnostic variable inherited from the parent shell is cleared first,
# so this script's run is fully described by its own arguments plus the log.
#
# Env vars are set on THIS powershell process so the child inherits them;
# Start-Process does not forward env otherwise.
param(
    [switch]$Help,
    [string]$Exe = 'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\farcry3_d3d11.exe',
    [string]$WorkDir = 'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin',
    # Framerate bisect: load and forward the proxy but install no vtable hooks.
    # Separates "a hooked call is expensive" from "the proxy's presence is expensive".
    [string]$NoHooks = '0',
    # Comma-separated hook names to leave uninstalled, for narrowing the framerate
    # regression to a specific hook group. Exact hook names only, and matched exactly:
    # naming Map must not also skip Unmap.
    [string]$SkipHooks = '',
    # Decode-measurement mode: arm the camera decode probe (plus resolve/jitter)
    # through env so an unattended, scripted run captures the reject/decode log. The F10
    # HUD ignores injected keypresses, so these knobs cannot be toggled at runtime for a
    # run driven by the harness; env is the only reproducible path. Off by default so the
    # shipping launch (resolve disabled, probe off) is unchanged.
    [string]$Measure = '0',
    # Show-depth mode for the run (writes FC3_TAA_SHOWDEPTH and enables resolve).
    # Off by default; set to e.g. 2 to match the marker-mode baseline.
    [string]$Showdepth = '0',
    # Force the diagnostics HUD open at load (FC3_TAA_HUDTEST). The F10 poll needs a
    # real keypress, so an unattended HUD verification run has to open it via env.
    [string]$Hudtest = '0',
    # Crash-investigation trace (diagnostic): FC3_TAA_CRASHLOG=1 writes hooked-method
    # entry/exit, DSV in/out transitions, resolve begin/end and resource destruction —
    # each stamped with the thread id — to logs/crash.log. Off by default; pair with a
    # build.ps1 -Diagnostic deploy.
    [string]$Crashlog = '0',
    # Diagnostics logging (FC3_TAA_DIAG=1): the B_DIAG flag the lifecycle bookkeeping,
    # the ml_* lines and the vq: measurement heartbeat are gated on. Off by default;
    # env is the only reproducible path for an unattended run (the HUD ignores
    # injected keypresses).
    [string]$Diag = '0',
    # Stage-5 depth selector (FC3_TAA_DEPTHSEL=1, B_DEPTHSEL): the resolve consumes
    # the selector's PublishedDepthSlot boundary and normal mode issues the proven
    # K1 capture. Off by default (legacy tracker path). Also enables resolve, like
    # -Showdepth, because on_present returns early unless it is on.
    [string]$Depthsel = '0',
    # Stage-6 async validation (FC3_TAA_VALIDATE=1, B_VALIDATE): the ValidationManager
    # enqueues EVENT queries after each capture copy and ingests contract S/C results at
    # Present. Off by default. Also enables resolve, like -Showdepth, because on_present
    # returns early unless it is on; pair with -Depthsel because captures only flow in
    # normal mode with the selector active.
    [string]$Validate = '0'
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

# Start from a clean slate. A shell that ran an older version of this script, or an
# interactive FC3_TAA_HW=0.9 left behind by hand, would otherwise silently configure
# the run and the log would not say where the value came from.
Get-ChildItem Env: | Where-Object { $_.Name -like 'FC3_TAA_*' } | ForEach-Object {
    Remove-Item "Env:$($_.Name)" -ErrorAction SilentlyContinue
}

if ($NoHooks -ne '0') { $env:FC3_TAA_NOHOOKS = $NoHooks }
if ($SkipHooks -ne '') { $env:FC3_TAA_SKIP_HOOKS = $SkipHooks }
if ($Hudtest -ne '0') { $env:FC3_TAA_HUDTEST = $Hudtest }
if ($Crashlog -ne '0') { $env:FC3_TAA_CRASHLOG = $Crashlog }
if ($Diag -ne '0') { $env:FC3_TAA_DIAG = $Diag }
if ($Depthsel -ne '0') {
    $env:FC3_TAA_DEPTHSEL = $Depthsel
    # The stage-5 selector publishes and the resolve consumes it inside on_present,
    # which returns early unless resolve is enabled.
    $env:FC3_TAA = '1'
}
if ($Validate -ne '0') {
    $env:FC3_TAA_VALIDATE = $Validate
    # Validation ingestion lives inside on_present, which returns early unless resolve
    # is enabled; a validation run must enable it.
    $env:FC3_TAA = '1'
}
if ($Showdepth -ne '0') {
    $env:FC3_TAA_SHOWDEPTH = $Showdepth
    # The Present-side readback of the PoC lives inside on_present, which returns
    # early unless resolve is enabled; a showdepth run must enable it.
    $env:FC3_TAA = '1'
}
if ($Measure -ne '0') {
    # Run-1 measurement config: resolve on, camera decode probe on, jitter on (required
    # for temporal sampling), verbose logging on. Set after the env-clear so it survives.
    $env:FC3_TAA = '1'
    $env:FC3_TAA_CAM = '1'
    $env:FC3_TAA_JITTER = '1'
}

Write-Host "launch: NOHOOKS=$NoHooks SKIP='$SkipHooks'"
if ($Showdepth -ne '0') { Write-Host "launch: SHOWDEPTH=$Showdepth -> resolve enabled via env" }
if ($Crashlog -ne '0') { Write-Host "launch: CRASHLOG=$Crashlog -> crash trace armed (logs/crash.log)" }
if ($Diag -ne '0') { Write-Host "launch: DIAG=$Diag -> diagnostics logging armed (B_DIAG)" }
if ($Depthsel -ne '0') { Write-Host "launch: DEPTHSEL=$Depthsel -> stage-5 selector + published boundary armed (resolve enabled)" }
if ($Validate -ne '0') { Write-Host "launch: VALIDATE=$Validate -> stage-6 async validation armed (resolve enabled)" }
if ($Measure -ne '0') { Write-Host "launch: MEASURE=1 -> resolve+cam-decode+jitter armed via env" }
Write-Host "launch: all other diagnostics are HUD controls -- press F10 in game."
Write-Host "launch: the log records the startup defaults and every later HUD change."

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -PassThru
Write-Host "launched parent pid=$($p.Id)"