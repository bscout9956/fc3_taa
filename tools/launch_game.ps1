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
#   -Dump                   FC3_TAA_DUMP=1 in-process full dump on first hardware
#                           exception (logs/crashdumps), WER-independent
#   -Diag                   FC3_TAA_DIAG=1 diagnostics logging (B_DIAG-gated bookkeeping)
#   -Validate               FC3_TAA_VALIDATE=1 stage-6 async validation (staging ring +
#                           contract S/C/I ingestion at Present; enables resolve)
#   -StaticCapture          capture directory for the raw 1280x720 static test
#   -ResolveComparison      capture directory for the paired 1280x720 resolve test
#   -DepthProbe             add bound depth, previous UV, and reason to the paired test
#   -WeaponProbe            capture pre-HUD Motion Grid color and tap decisions at 2560x1440
#   -HudDofProbe            compare pre-HUD and presented Motion Grid frames in DoF on/off subfolders
#   -MotionVecProbe         capture the 1440p weapon probe in motion-vector on/off subfolders
#   -ViewmodelProbe         capture native viewmodel vectors alongside the masked pre-HUD resolve
#   -FanProbe               capture Amanaki fan vectors at 2560x1440 with the weapon mask on
#   -FanResolve             enable fan vectors in the live 2560x1440 Motion Grid resolve
#   -ObjectVectorRules path enable live rigid and skinned world vectors from a traced draw profile
#   -AutoNpcVectors        match compatible NPC materials and mesh ranges automatically
#   -ObjectClip path        save paired 1440p pre-HUD crops when a start marker is written (-FanClip alias)
#   -SightProbe             add the experimental reflex-sight resolve to -ViewmodelProbe
#   -NoWeaponMask           disable Motion Grid's default 1.5-unit foreground mask
#   -WeaponMaskTrial        explicitly enable the mask (compatible with older test commands)
#   -FixedGrid              opt in to the stationary four-phase resolve
#   -MotionGrid             explicitly select adaptive Motion Grid (the gameplay default)
#   -StaticEdgeTrial        allow small color drift between repeated Rook phases in adaptive Motion Grid
#   -MotionClarity          use Motion Grid and skip stationary phase averaging
#   -Shipping               select the legacy resolve for comparison
#   -MotionComparison       capture one longer trial in the selected resolve mode
#   -CyclicRaw              enable the legacy cyclic raw-frame resolve
#   -MotionVec / -MvRad     motion-vector stage (FC3_TAA_MOTIONVEC / FC3_TAA_MVRAD).
#                           No HUD widget yet, so it is env-armed like the probes.
#   -DaylightTest           enable the campaign time-of-day probe in this directory
#   -RoofTrace              save an opt-in four-frame scene crop and binding trace
#   -UiTrace                capture one frame's back-buffer draw boundaries
#
# Stage 7 note: the -Depthsel switch (FC3_TAA_DEPTHSEL) is gone — the depth
# rewrite's legacy path and its config switch were deleted together, and the
# depthsys selector is the unconditional depth authority.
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
    # First-chance full dump, independent of WER. A handled hardware exception can
    # consume the process's single capture. Use -Dump 1 to arm it.
    [string]$Dump = '0',
    # Diagnostics logging (FC3_TAA_DIAG=1): the B_DIAG flag the lifecycle bookkeeping,
    # the ml_* lines and the vq: measurement heartbeat are gated on. Off by default;
    # env is the only reproducible path for an unattended run (the HUD ignores
    # injected keypresses).
    [string]$Diag = '0',
    # Stage-6 async validation (FC3_TAA_VALIDATE=1, B_VALIDATE): the ValidationManager
    # enqueues EVENT queries after each capture copy and ingests contract S/C results at
    # Present. Off by default. Also enables resolve, like -Showdepth, because on_present
    # returns early unless it is on.
    [string]$Validate = '0',
    [string]$StaticCapture = '',
    [string]$ResolveComparison = '',
    [switch]$DepthProbe,
    [switch]$WeaponProbe,
    [switch]$HudDofProbe,
    [switch]$MotionVecProbe,
    [switch]$ViewmodelProbe,
    [switch]$FanProbe,
    [switch]$FanResolve,
    [string]$ObjectVectorRules = '',
    [switch]$AutoNpcVectors,
    [Alias('FanClip')][string]$ObjectClip = '',
    [switch]$SightProbe,
    [switch]$WeaponMaskTrial,
    [switch]$NoWeaponMask,
    [switch]$FixedGrid,
    [switch]$MotionGrid,
    [switch]$StaticEdgeTrial,
    [switch]$MotionClarity,
    [switch]$Shipping,
    [switch]$MotionComparison,
    [switch]$CyclicRaw,
    [switch]$MotionVec,
    [string]$MvRad = '',
    [string]$DaylightTest = '',
    [string]$RoofTrace = '',
    [string]$UiTrace = ''
)

if ($StaticCapture -ne '' -and $ResolveComparison -ne '') {
    throw 'Choose either StaticCapture or ResolveComparison.'
}
if ($DepthProbe -and $ResolveComparison -eq '') {
    throw 'DepthProbe requires a ResolveComparison directory.'
}
if ($WeaponProbe -and $ResolveComparison -eq '') {
    throw 'WeaponProbe requires a ResolveComparison directory.'
}
if ($HudDofProbe -and $ResolveComparison -eq '') {
    throw 'HudDofProbe requires a ResolveComparison directory.'
}
if ($FixedGrid -and ($DepthProbe -or $StaticCapture -ne '')) {
    throw 'FixedGrid supports the paired color comparison.'
}
if (($MotionGrid -or $MotionClarity) -and ($Shipping -or $FixedGrid -or $CyclicRaw -or $DepthProbe -or $StaticCapture -ne '')) {
    throw 'Choose one grid mode. MotionGrid supports the paired color comparison.'
}
if ($MotionComparison -and ($ResolveComparison -eq '' -or $DepthProbe)) {
    throw 'MotionComparison requires a paired color comparison directory.'
}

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
if ($Dump -eq '1') { $env:FC3_TAA_DUMP = '1' }
if ($Diag -ne '0') { $env:FC3_TAA_DIAG = $Diag }
if ($StaticCapture -ne '') {
    $env:FC3_TAA_STATIC_CAPTURE = [IO.Path]::GetFullPath($StaticCapture)
    $env:FC3_TAA_LOG = 'info'
}
if ($MotionVecProbe -and ($ResolveComparison -eq '' -or $HudDofProbe)) {
    throw '-MotionVecProbe requires -ResolveComparison and cannot be combined with -HudDofProbe'
}
if ($ViewmodelProbe) {
    if ($ResolveComparison -eq '' -or $NoWeaponMask -or $MotionVecProbe -or $HudDofProbe -or $RoofTrace) {
        throw '-ViewmodelProbe requires -ResolveComparison with the weapon mask on and no other draw probe'
    }
    $WeaponProbe = $true
    $WeaponMaskTrial = $true
    $env:FC3_TAA_VIEWMODEL_PROBE = '1'
}
if ($FanProbe) {
    if ($ResolveComparison -eq '' -or $NoWeaponMask -or $ViewmodelProbe -or $MotionVecProbe -or
        $HudDofProbe -or $RoofTrace -or $Shipping -or $FixedGrid -or $CyclicRaw) {
        throw '-FanProbe requires -ResolveComparison with the weapon mask on and no other draw probe or resolve mode'
    }
    $WeaponProbe = $true
    $WeaponMaskTrial = $true
    $env:FC3_TAA_FAN_PROBE = '1'
}
if ($ObjectClip -ne '' -and -not $FanResolve -and $ObjectVectorRules -eq '' -and -not $AutoNpcVectors) {
    throw '-ObjectClip requires -FanResolve, -ObjectVectorRules, or -AutoNpcVectors'
}
if ($FanResolve -and $ObjectVectorRules -ne '') { throw 'Choose either -FanResolve or -ObjectVectorRules' }
if ($AutoNpcVectors -and ($FanResolve -or $ObjectVectorRules -ne '')) {
    throw '-AutoNpcVectors cannot be combined with -FanResolve or -ObjectVectorRules'
}
if ($FanResolve -or $ObjectVectorRules -ne '' -or $AutoNpcVectors) {
    if ($NoWeaponMask -or $Shipping -or $FixedGrid -or $CyclicRaw -or $MotionClarity -or $MotionVec -or
        $FanProbe -or $ViewmodelProbe -or $MotionVecProbe -or $RoofTrace -or $HudDofProbe -or
        $ResolveComparison -ne '' -or $StaticCapture -ne '') {
        throw 'Live object vectors require adaptive Motion Grid with the weapon mask on and no other capture'
    }
    $MotionGrid = $true
    $WeaponMaskTrial = $true
    if ($FanResolve) { $env:FC3_TAA_FAN_RESOLVE = '1' }
    if ($AutoNpcVectors) { $env:FC3_TAA_AUTO_NPC_VECTORS = '1' }
    if ($ObjectVectorRules -ne '') {
        if (-not (Test-Path -LiteralPath $ObjectVectorRules -PathType Leaf)) {
            throw 'Object vector rules file could not be found'
        }
        $env:FC3_TAA_OBJECT_RULES = (Resolve-Path -LiteralPath $ObjectVectorRules).ProviderPath
    }
    if ($ObjectClip -ne '') {
        $env:FC3_TAA_OBJECT_CLIP = [IO.Path]::GetFullPath($ObjectClip)
        $env:FC3_TAA_LOG = 'info'
    }
}
if ($SightProbe) {
    if (-not $ViewmodelProbe) { throw '-SightProbe requires -ViewmodelProbe' }
    $env:FC3_TAA_SIGHT_PROBE = '1'
}
if ($ResolveComparison -ne '') {
    $env:FC3_TAA_RESOLVE_COMPARISON = [IO.Path]::GetFullPath($ResolveComparison)
    $env:FC3_TAA_LOG = 'info'
}
if ($DepthProbe) { $env:FC3_TAA_DEPTH_PROBE = '1' }
if ($FixedGrid) { $env:FC3_TAA_FIXED_GRID = '1' }
if ($WeaponProbe -or $HudDofProbe -or $MotionVecProbe -or $MotionGrid -or $MotionClarity) {
    $env:FC3_TAA_MOTION_GRID = '1'
} elseif ($Shipping -or $FixedGrid -or $CyclicRaw -or $StaticCapture -ne '' -or $ResolveComparison -ne '') {
    $env:FC3_TAA_MOTION_GRID = '0'
} else {
    $env:FC3_TAA_MOTION_GRID = '1'
}
if ($MotionClarity) { $env:FC3_TAA_MOTION_CLARITY = '1' }
if ($StaticEdgeTrial) { $env:FC3_TAA_STATIC_EDGE_TRIAL = '1' }
if ($MotionComparison) { $env:FC3_TAA_MOTION_COMPARISON = '1' }
if ($WeaponProbe) { $env:FC3_TAA_WEAPON_PROBE = '1' }
if ($HudDofProbe) { $env:FC3_TAA_HUD_DOF_PROBE = '1' }
if ($MotionVecProbe) { $env:FC3_TAA_MOTION_VECTOR_PROBE = '1' }
if ($WeaponMaskTrial) { $env:FC3_TAA_WEAPON_MASK_TRIAL = '1' }
if ($NoWeaponMask) { $env:FC3_TAA_WEAPON_MASK_TRIAL = '0' }
if ($CyclicRaw) { $env:FC3_TAA_CYCLIC = '1' }
if ($MotionVec) { $env:FC3_TAA_MOTIONVEC = '1' }
if ($MvRad -ne '') { $env:FC3_TAA_MVRAD = $MvRad }
if ($DaylightTest -ne '') { $env:FC3_TAA_DAYLIGHT_TEST = [IO.Path]::GetFullPath($DaylightTest) }
if ($RoofTrace -ne '') { $env:FC3_TAA_ROOF_TRACE = [IO.Path]::GetFullPath($RoofTrace) }
if ($UiTrace -ne '') {
    $env:FC3_TAA_UI_TRACE = [IO.Path]::GetFullPath($UiTrace)
    $env:FC3_TAA_LOG = 'info'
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
if ($Validate -ne '0') { Write-Host "launch: VALIDATE=$Validate -> stage-6 async validation armed (resolve enabled)" }
if ($Measure -ne '0') { Write-Host "launch: MEASURE=1 -> resolve+cam-decode+jitter armed via env" }
if ($Dump -eq '1') { Write-Host "launch: DUMP=1 -> first-chance full dump armed via env" }
Write-Host "launch: all other diagnostics are HUD controls -- press F10 in game."
Write-Host "launch: the log records the startup defaults and every later HUD change."

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -PassThru
Write-Host "launched parent pid=$($p.Id)"
