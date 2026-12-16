param(
    [string]$Trial = 'campaign',
    [ValidateSet('bypass', 'motion-grid', 'shipping')][string]$Mode = 'bypass',
    [switch]$Roof,
    [switch]$FrameTrace,
    [switch]$VertexTrace,
    [switch]$SameCameraAB,
    [switch]$MotionClarity
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$directory = Join-Path $PSScriptRoot $Trial
$python = "$repo\harness\.venv\Scripts\python.exe"
$harness = "$repo\tools\fc3_ctl.py"
if (Get-Process -Name farcry3_d3d11 -ErrorAction SilentlyContinue) { throw 'FC3 is already running' }
if ((Test-Path -LiteralPath $directory) -and (Get-ChildItem -LiteralPath $directory -Force)) {
    throw 'Choose a new trial directory'
}
New-Item -ItemType Directory -Path $directory -Force | Out-Null
$trace = @{}
if ($SameCameraAB) {
    if ($Mode -ne 'shipping' -and -not ($Mode -eq 'motion-grid' -and $MotionClarity)) {
        throw 'The same-camera comparison starts with shipping or motion clarity'
    }
    $trace.UiTrace = "$directory\ui-identity"
    New-Item -ItemType Directory -Path $trace.UiTrace | Out-Null
}
if ($FrameTrace) {
    $trace.RoofTrace = "$directory\trace"
    New-Item -ItemType Directory -Path $trace.RoofTrace | Out-Null
    if ($VertexTrace) {
        New-Item -ItemType File -Path "$($trace.RoofTrace)\trace-vertex" | Out-Null
    }
}
if (-not (Get-Process -Name upc -ErrorAction SilentlyContinue)) {
    Start-Process 'C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe' -WindowStyle Hidden
    Start-Sleep -Seconds 15
}
if ($Mode -eq 'bypass') {
    & "$repo\tools\launch_game.ps1" -DaylightTest $directory -StaticCapture $directory @trace
} else {
    & "$repo\tools\launch_game.ps1" -DaylightTest $directory -ResolveComparison $directory `
        -MotionComparison -MotionGrid:($Mode -eq 'motion-grid') -MotionClarity:$MotionClarity @trace
}
$game = $null
for ($i = 0; $i -lt 25 -and -not $game; $i++) {
    Start-Sleep -Seconds 1
    $game = Get-Process -Name farcry3_d3d11 -ErrorAction SilentlyContinue | Select-Object -First 1
}
if (-not $game) { throw 'FC3 failed to start' }
$remaining = 55 - ((Get-Date) - $game.StartTime).TotalSeconds
if ($remaining -gt 0) { Start-Sleep -Seconds $remaining }
& $python $harness enter $game.Id --wait 90
if ($LASTEXITCODE -ne 0) { throw 'Unable to load the existing save' }
Start-Sleep -Seconds 18
& $python $harness geometry $game.Id
if ($LASTEXITCODE -ne 0) { throw 'Unable to verify game window geometry' }
Set-Content -LiteralPath "$directory\pid.txt" -Value $game.Id
& $python "$PSScriptRoot\command.py" $directory snapshot before
& $python "$PSScriptRoot\command.py" $directory read
if ($LASTEXITCODE -ne 0) { throw 'Campaign clock did not respond' }
if ($Roof) {
    & $python "$PSScriptRoot\command.py" $directory hold 14
    if ($LASTEXITCODE -ne 0) { throw 'Could not lock daylight' }
    for ($i = 0; $i -lt 3; $i++) {
        & $python $harness look $game.Id 550 0
        if ($LASTEXITCODE -ne 0) { throw 'Could not turn toward the safehouse door' }
        Start-Sleep -Milliseconds 160
    }
    & $python $harness key $game.Id 57 --hold 650
    & $python $harness key $game.Id 45 --hold 850
    Start-Sleep -Seconds 2
    & $python $harness key $game.Id 57 --hold 850
    & $python $harness look $game.Id 330 -200
    Start-Sleep -Milliseconds 300
    & $python $harness key $game.Id 57 --hold 1250
    & $python $harness look $game.Id 60 -130
    Start-Sleep -Milliseconds 300
    & $python $harness look $game.Id 115 0
    Start-Sleep -Seconds 2
    & $python "$PSScriptRoot\command.py" $directory snapshot roof-setup
    if ($LASTEXITCODE -ne 0) { throw 'Could not capture the roof setup' }
}
