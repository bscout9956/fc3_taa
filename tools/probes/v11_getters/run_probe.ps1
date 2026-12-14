# Compile-only V11 getter-coverage probe (REDESIGN_SPEC §6.2 V11).
#
#   pwsh -NoProfile -File tools/probes/v11_getters/run_probe.ps1
#
# Prints one "covered <method>" line per policy-A getter the SDK provides, then
# either "V11 PROBE: all policy-A getters present" (exit 0) or a compile error
# naming the first missing member (non-zero exit = fail-closed: that category
# has no documented getter, so Contract R must stay disabled for it).
$ErrorActionPreference = 'Stop'
$dir = $PSScriptRoot
$vcvars = 'C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat'
if (-not (Test-Path $vcvars)) {
    $vcvars = (Get-ChildItem 'C:\Program Files*\Microsoft Visual Studio' -Recurse -Filter vcvars64.bat -ErrorAction SilentlyContinue |
        Select-Object -First 1).FullName
    if (-not $vcvars) { Write-Error 'vcvars64.bat not found'; exit 1 }
}
Push-Location $dir
cmd /c "call `"$vcvars`" >nul && cl /nologo /c /std:c++17 /EHsc v11_probe.cpp"
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { Write-Host "V11 PROBE FAILED (compile exit $code) — a policy-A category lacks a getter" -ForegroundColor Red; exit 1 }
Write-Host 'V11 PROBE OK' -ForegroundColor Green
exit 0
