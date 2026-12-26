# Paired FXAA on/off captures for the run-3 toggle test. Each pair: open HUD (F10),
# click the FXAA-off checkbox (client coords derived from the HUD screenshot), close
# HUD, capture. State alternates so any slow scene drift shows up as pair noise.
param([int]$Pid_ = 19008, [int]$Pairs = 3, [string]$Dir = "evidence/fxaa_notaa/pairs")

$ctl = "./harness/.venv/Scripts/python.exe"
New-Item -ItemType Directory -Force -Path $Dir | Out-Null

for ($i = 1; $i -le $Pairs; $i++) {
    & $ctl tools/fc3_ctl.py key $Pid_ 79 | Out-Null      # open HUD
    Start-Sleep -Milliseconds 1500
    & $ctl tools/fc3_ctl.py click $Pid_ 77 374 | Out-Null # toggle FXAA off
    Start-Sleep -Milliseconds 1200
    & $ctl tools/fc3_ctl.py key $Pid_ 79 | Out-Null      # close HUD
    Start-Sleep -Milliseconds 1500
    pwsh -NoProfile -File tools/capture.ps1 -ProcId $Pid_ -OutFile "$Dir/pair${i}_toggled.png" | Out-Null
    Start-Sleep -Seconds 2
    pwsh -NoProfile -File tools/capture.ps1 -ProcId $Pid_ -OutFile "$Dir/pair${i}_opposite.png" | Out-Null
    Start-Sleep -Seconds 1
}
Write-Host "done: $Dir"
