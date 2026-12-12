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
#   -DumpArmMs              the unattended equivalent of the HUD's capture buttons;
#                           injected keypresses do not register with the F10 poll, so a
#                           run with nobody at the keyboard needs this.
#   -Help                   show this help.
#
# Switch inventory (each declaration carries a longer comment):
#   -Exe / -WorkDir         game binary and working directory
#   -Measure                camera-decode measurement mode (env-armed, unattended)
#   -Qiprobe                QueryInterface probe on extended-interface wrappers
#   -S58cap                 s58-capture reproduction PoC (env-gated)
#   -Showdepth              show-depth mode for the run (enables resolve)
#   -Hudtest                force the diagnostics HUD open at load
#   -Crashlog               FC3_TAA_CRASHLOG=1 crash trace (pair with a -Diagnostic build)
#   -ReshadeDepth           ReShade-style depth detection (-reshade-depth switch, startup-only)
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
    # Arm the full dump burst this many ms after load. 0 leaves it to the HUD.
    [string]$DumpArmMs = '0',
    # Decode-measurement mode: arm the camera decode probe (plus resolve/jitter/verbose)
    # through env so an unattended, scripted run captures the reject/decode log. The F10
    # HUD ignores injected keypresses, so these knobs cannot be toggled at runtime for a
    # run driven by the harness; env is the only reproducible path. Off by default so the
    # shipping launch (resolve disabled, probe off) is unchanged.
    [string]$Measure = '0',
    # QI probe (diagnostic): hook QueryInterface on every hooked context/device and
    # count calls on extended-interface wrappers (ID3D11DeviceContext1..4). Off by
    # default; the probe build ignores it unless set to 1.
    [string]$Qiprobe = '0',
    # s58-capture reproduction PoC (diagnostic): env-gated capture-at-unbind of the
    # back-buffer-sized depth candidate, no verdict gate, no probe. Off by default.
    [string]$S58cap = '0',
    # Show-depth mode for the run (writes FC3_TAA_SHOWDEPTH and enables resolve).
    # Off by default; set to e.g. 2 to match the marker-mode baseline.
    [string]$Showdepth = '0',
    # Force the diagnostics HUD open at load (FC3_TAA_HUDTEST). The F10 poll needs a
    # real keypress, so an unattended HUD verification run has to open it via env.
    [string]$Hudtest = '0',
    # Crash-investigation trace (diagnostic): FC3_TAA_CRASHLOG=1 writes hooked-method
    # entry/exit, DSV in/out transitions, capture src/dst pointers, readback HRESULTs,
    # resolve begin/end and resource destruction — each stamped with the thread id —
    # to logs/crash.log. Off by default; pair with a build.ps1 -Diagnostic deploy.
    [string]$Crashlog = '0',
    # ReShade-style depth detection (taaproxy/src/reshade_depth.rs): the ported
    # tracker selects FC3's scene depth-stencil statistically (draw workload +
    # aspect-ratio filter) and the resolve samples it, instead of the classic
    # candidate probe. Passed to the game as `-reshade-depth` (the proxy scans the
    # command line) and set as FC3_TAA_RESHADE_DEPTH for the env path. Startup-only,
    # like NoHooks; off by default, so the classic depth path is unchanged.
    [string]$ReshadeDepth = '0'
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
if ($DumpArmMs -ne '0') { $env:FC3_TAA_DUMPARM_MS = $DumpArmMs }
if ($Qiprobe -ne '0') { $env:FC3_TAA_QIPROBE = $Qiprobe }
if ($S58cap -ne '0') { $env:FC3_TAA_S58CAP = $S58cap }
if ($Hudtest -ne '0') { $env:FC3_TAA_HUDTEST = $Hudtest }
if ($Crashlog -ne '0') { $env:FC3_TAA_CRASHLOG = $Crashlog }
if ($ReshadeDepth -ne '0') { $env:FC3_TAA_RESHADE_DEPTH = $ReshadeDepth }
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
    $env:FC3_TAA_VERBOSE = '1'
}

Write-Host "launch: NOHOOKS=$NoHooks SKIP='$SkipHooks' DUMPARM_MS=$DumpArmMs"
if ($Qiprobe -ne '0') { Write-Host "launch: QIPROBE=$Qiprobe" }
if ($S58cap -ne '0') { Write-Host "launch: S58CAP=$S58cap" }
if ($Showdepth -ne '0') { Write-Host "launch: SHOWDEPTH=$Showdepth -> resolve enabled via env" }
if ($Crashlog -ne '0') { Write-Host "launch: CRASHLOG=$Crashlog -> crash trace armed (logs/crash.log)" }
if ($ReshadeDepth -ne '0') { Write-Host "launch: RESHADEDEPTH=$ReshadeDepth -> ReShade-style depth detection armed (-reshade-depth)" }
if ($Measure -ne '0') { Write-Host "launch: MEASURE=1 -> resolve+cam-decode+jitter+verbose armed via env" }
Write-Host "launch: all other diagnostics are HUD controls -- press F10 in game."
# FC3_TAA is no longer set here, so the resolve starts at its shipping default: off.
# Say so, or the first launch after this change looks like a regression.
Write-Host "launch: the resolve starts DISABLED -- tick 'Enable resolve' in the HUD."
Write-Host "launch: the log records the startup defaults and every later HUD change."

# Game command-line arguments: `-reshade-depth` is read by the proxy from the
# process command line (GetCommandLineW), so a manual launch with the switch also
# arms the ReShade-style depth path without the env var.
$gameArgs = @()
if ($ReshadeDepth -ne '0') { $gameArgs += '-reshade-depth' }

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -ArgumentList $gameArgs -PassThru
Write-Host "launched parent pid=$($p.Id)"