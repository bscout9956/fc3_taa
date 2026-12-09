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
#
# Every FC3_TAA_* diagnostic variable inherited from the parent shell is cleared first,
# so this script's run is fully described by its own arguments plus the log.
#
# Env vars are set on THIS powershell process so the child inherits them;
# Start-Process does not forward env otherwise.
param(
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
    [string]$DumpArmMs = '0'
)

# Start from a clean slate. A shell that ran an older version of this script, or an
# interactive FC3_TAA_HW=0.9 left behind by hand, would otherwise silently configure
# the run and the log would not say where the value came from.
Get-ChildItem Env: | Where-Object { $_.Name -like 'FC3_TAA_*' } | ForEach-Object {
    Remove-Item "Env:$($_.Name)" -ErrorAction SilentlyContinue
}

if ($NoHooks -ne '0') { $env:FC3_TAA_NOHOOKS = $NoHooks }
if ($SkipHooks -ne '') { $env:FC3_TAA_SKIP_HOOKS = $SkipHooks }
if ($DumpArmMs -ne '0') { $env:FC3_TAA_DUMPARM_MS = $DumpArmMs }
$env:DXVK_CONFIG_FILE = 'C:\vibedev\fc3_taa\dxvk.conf'

Write-Host "launch: NOHOOKS=$NoHooks SKIP='$SkipHooks' DUMPARM_MS=$DumpArmMs"
Write-Host "launch: DXVK_CONFIG_FILE=$env:DXVK_CONFIG_FILE"
Write-Host "launch: all other diagnostics are HUD controls -- press F10 in game."
# FC3_TAA is no longer set here, so the resolve starts at its shipping default: off.
# Say so, or the first launch after this change looks like a regression.
Write-Host "launch: the resolve starts DISABLED -- tick 'Enable resolve' in the HUD."
Write-Host "launch: the log records the startup defaults and every later HUD change."

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -PassThru
Write-Host "launched parent pid=$($p.Id)"