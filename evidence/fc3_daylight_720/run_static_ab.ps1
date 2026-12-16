param([Parameter(Mandatory)][string]$Trial)

$ErrorActionPreference = 'Stop'
$directory = Join-Path $PSScriptRoot $Trial
$python = "$PSScriptRoot\..\..\harness\.venv\Scripts\python.exe"

function Invoke-Probe([string]$Operation) {
    & $python "$PSScriptRoot\command.py" $directory $Operation
    if ($LASTEXITCODE -ne 0) { throw "Campaign command failed: $Operation" }
}

function Capture-Trial([string]$Path) {
    New-Item -ItemType File -Path "$Path\start" | Out-Null
    $deadline = (Get-Date).AddSeconds(35)
    while (-not (Test-Path "$Path\done")) {
        if (Test-Path "$Path\error") { throw (Get-Content "$Path\error" -Raw) }
        if ((Get-Date) -ge $deadline) { throw "No completed frame capture at $Path" }
        Start-Sleep -Milliseconds 300
    }
    Get-Content "$Path\done"
}

Invoke-Probe read
Capture-Trial $directory
Invoke-Probe motion-grid
Start-Sleep -Seconds 5
Capture-Trial "$directory\motion-grid"
Invoke-Probe read
Invoke-Probe release
