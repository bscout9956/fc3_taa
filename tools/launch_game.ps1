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
    [string]$Diag = ''
)

$env:FC3_TAA = $Taa
$env:FC3_TAA_PASS = $Pass
$env:FC3_TAA_BLIT = $Blit
$env:FC3_TAA_RB = $Rb
if ($Diag -ne '') { $env:FC3_TAA_DIAG = $Diag } else { Remove-Item Env:FC3_TAA_DIAG -ErrorAction SilentlyContinue }
$env:DXVK_CONFIG_FILE = 'C:\vibedev\fc3_taa\dxvk.conf'

Write-Host "FC3_TAA=$env:FC3_TAA PASS=$Pass BLIT=$Blit RB=$Rb DIAG=$Diag"
Write-Host "DXVK_CONFIG_FILE=$env:DXVK_CONFIG_FILE"

$p = Start-Process -FilePath $Exe -WorkingDirectory $WorkDir -PassThru
Write-Host "launched parent pid=$($p.Id)"