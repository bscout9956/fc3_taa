# Launch FC3 (DX11 exe) through the TAA proxy with the debug env set.
# Env vars are set on THIS powershell process so the child inherits them;
# Start-Process does not forward env otherwise.
param(
    [string]$Exe = 'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\farcry3_d3d11.exe',
    [string]$WorkDir = 'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin',
    [string]$Taa = '1',
    # Diagnostic split for the black-frame bug. Pass='1' forces history weight 0,
    # Blit='1' copies the back buffer in and out without drawing, Rb='1' logs the
    # byte means of the mirror / render target / back buffer on sampled frames.
    [string]$Pass = '0',
    [string]$Blit = '0',
    [string]$Rb = '0',
    # Isolation shader: 'const' paints the back buffer solid magenta, 'pass'
    # blits the mirror through Texture2D.Load. Empty = the real TAA resolve.
    [string]$Diag = '',
    # Draw-time constant-buffer readback: copies the CBs actually bound to the
    # VS/PS into a CPU-readable buffer and logs their bytes. Armed when the F10
    # dump gate opens, then samples a fixed number of frames.
    [string]$CbRead = '0',
    # Dense constant-buffer scan. Drops the CBREAD throttle for a bounded window so
    # every bind is read and logged, which is what "does any bound buffer decode as a
    # camera, every frame" needs. Requires -CbRead 1.
    #
    # The window is bounded by -CbCanBinds and -CbCanMs, whichever lands first. It used
    # to be bounded by a frame count read from the shared frame counter, which Present
    # advances; that counter stalled and the window never closed, so the throttle came
    # off and 1914 forced GPU syncs landed in half a second.
    [string]$CbCan = '0',
    [string]$CbCanBinds = '4000',
    [string]$CbCanMs = '2000',
    # Arm the dump gate this many ms after load instead of waiting for F10. Injected
    # keypresses do not register with the F10 poll, so unattended runs need this.
    [string]$DumpArmMs = '0',
    # Read ceiling for the CBREAD burst. The compiled default is spent entirely during
    # the menu phase, which leaves an in-world run with nothing to sample.
    [string]$CbReadMax = '0',
    # Framerate bisect: load and forward the proxy but install no vtable hooks.
    # Separates "a hooked call is expensive" from "the proxy's presence is expensive".
    [string]$NoHooks = '0',
    # Comma-separated hook names to leave uninstalled, for narrowing the
    # framerate regression to a specific hook group. Exact hook names only.
    [string]$SkipHooks = '',
    # Map/Unmap byte tracing. Off by default because it costs ~120 FPS; turn it
    # on only for the runs that exist to dump constant-buffer bytes.
    [string]$Dump = '0',
    # Per-tier hex-dump allowances. The defaults are sized for a whole session, so
    # a long load spends them and an in-world capture afterwards samples nothing.
    # Set these for capture runs; 0 leaves the compiled-in default alone.
    [string]$Budget = '0',
    [string]$UsrBudget = '0',
    # Decode the camera out of its per-frame upload buffer and feed the matrices into
    # the TAA constant buffer. Costs one orthonormality check per mapped CB; the resolve
    # itself is unaffected until history weight rises above 0.
    [string]$Cam = '0',
    # Restrict camera publication to buffers the driver actually bound to a hooked
    # shader stage, instead of last-Unmap-wins. Off by default; needs -Cam 1.
    [string]$Camsel = '0',
    # Tolerance on the camera guard's position-row w (float 155), which the guard wants
    # to be exactly 1.0. That field is not a w component: it varies every sample
    # (~1.0859), and the exact test rejected the real per-frame camera 6.3M times. 0
    # keeps the original exact comparison.
    [string]$Posw = '0',
    # Sign of the projection's m11, the one bit the captured data cannot settle. It
    # decides whether the image comes out vertically mirrored. '' leaves it unset so
    # camera.rs applies its own default (+1).
    [string]$M11Sign = '',
    # History blend weight for the resolve. 0 (default) reproduces the current frame
    # exactly, so it is the safe shipping value. Raise it to exercise the temporal
    # path; the reprojection only runs when the camera decode is valid.
    [string]$Hw = '',
    # Depth-rejection threshold. Set very high to disable rejection, which is what
    # makes a wrong reprojection visible instead of silently falling back to the
    # current frame.
    [string]$Dt = '',
    # Sub-pixel projection jitter. Without it every frame samples the same pixel, so
    # accumulation can only blur; this is what turns it into supersampling. Off by
    # default because it patches the game's constant buffers.
    [string]$Jit = '0'
)

$env:FC3_TAA = $Taa
$env:FC3_TAA_PASS = $Pass
$env:FC3_TAA_BLIT = $Blit
$env:FC3_TAA_RB = $Rb
if ($Diag -ne '') { $env:FC3_TAA_DIAG = $Diag } else { Remove-Item Env:FC3_TAA_DIAG -ErrorAction SilentlyContinue }
$env:FC3_TAA_CBREAD = $CbRead
if ($CbCan -ne '0') { $env:FC3_TAA_CBCAN = $CbCan } else { Remove-Item Env:FC3_TAA_CBCAN -ErrorAction SilentlyContinue }
if ($CbCan -ne '0') { $env:FC3_TAA_CBCAN_BINDS = $CbCanBinds } else { Remove-Item Env:FC3_TAA_CBCAN_BINDS -ErrorAction SilentlyContinue }
if ($CbCan -ne '0') { $env:FC3_TAA_CBCAN_MS = $CbCanMs } else { Remove-Item Env:FC3_TAA_CBCAN_MS -ErrorAction SilentlyContinue }
if ($DumpArmMs -ne '0') { $env:FC3_TAA_DUMPARM_MS = $DumpArmMs } else { Remove-Item Env:FC3_TAA_DUMPARM_MS -ErrorAction SilentlyContinue }
if ($CbReadMax -ne '0') { $env:FC3_TAA_CBREAD_MAX = $CbReadMax } else { Remove-Item Env:FC3_TAA_CBREAD_MAX -ErrorAction SilentlyContinue }
$env:FC3_TAA_NOHOOKS = $NoHooks
$env:FC3_TAA_SKIP_HOOKS = $SkipHooks
$env:FC3_TAA_DUMP = $Dump
if ($Budget -ne '0') {
    $env:FC3_TAA_CB_BUDGET = $Budget
    $env:FC3_TAA_CAND_BUDGET = $Budget
    $env:FC3_TAA_HOT_BUDGET = $Budget
    # Boot is what drains the default allowance, so keep the ungated pre-F10 window
    # small and spend the reserve on the gameplay burst instead.
    $env:FC3_TAA_EARLY_BUDGET = '300'
}
if ($UsrBudget -ne '0') { $env:FC3_TAA_USR_BUDGET = $UsrBudget }
$env:FC3_TAA_CAM = $Cam
if ($Camsel -ne '0') { $env:FC3_TAA_CAMSEL = $Camsel } else { Remove-Item Env:FC3_TAA_CAMSEL -ErrorAction SilentlyContinue }
if ($Posw -ne '0') { $env:FC3_TAA_POSW = $Posw } else { Remove-Item Env:FC3_TAA_POSW -ErrorAction SilentlyContinue }
if ($M11Sign -ne '') { $env:FC3_TAA_M11SIGN = $M11Sign } else { Remove-Item Env:FC3_TAA_M11SIGN -ErrorAction SilentlyContinue }
if ($Hw -ne '') { $env:FC3_TAA_HW = $Hw } else { Remove-Item Env:FC3_TAA_HW -ErrorAction SilentlyContinue }
if ($Dt -ne '') { $env:FC3_TAA_DT = $Dt } else { Remove-Item Env:FC3_TAA_DT -ErrorAction SilentlyContinue }
$env:FC3_TAA_JITTER = $Jit
$env:DXVK_CONFIG_FILE = 'C:\vibedev\fc3_taa\dxvk.conf'

Write-Host "FC3_TAA=$env:FC3_TAA PASS=$Pass BLIT=$Blit RB=$Rb DIAG=$Diag CBREAD=$CbRead NOHOOKS=$NoHooks SKIP=$SkipHooks DUMP=$Dump BUDGET=$Budget USRBUDGET=$UsrBudget CAM=$Cam CAMSEL=$Camsel POSW=$Posw M11SIGN=$M11Sign HW=$Hw DT=$Dt JITTER=$Jit"
Write-Host "DXVK_CONFIG_FILE=$env:DXVK_CONFIG_FILE"

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -PassThru
Write-Host "launched parent pid=$($p.Id)"