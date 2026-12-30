# Begin/End a disposable Ubisoft Connect FC3 save session. Exit Ubisoft Connect
# before either action. Run End before starting any normal campaign session.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidateSet('Begin','End','Check')][string]$Action,
    [Parameter(Mandatory)][string]$SaveDirectory
)

$ErrorActionPreference = 'Stop'
$launcher = Join-Path ${env:ProgramFiles(x86)} 'Ubisoft\Ubisoft Game Launcher\savegames'
$active = [IO.Path]::GetFullPath($SaveDirectory)
$parent = Split-Path -Parent $active
if ((Split-Path -Leaf $active) -ne '46' -or (Split-Path -Parent $parent) -ne $launcher) {
    throw 'Expected the Ubisoft Connect Far Cry 3 save folder under savegames\<account>\46.'
}
if ($Action -ne 'Check' -and (Get-Process farcry3_d3d11,farcry3,UbisoftConnect,upc,UplayWebCore -ErrorAction SilentlyContinue)) {
    throw 'Close Far Cry 3 and fully exit Ubisoft Connect before changing the save session.'
}
foreach ($directory in @($launcher, $parent)) {
    if ((Get-Item -LiteralPath $directory).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Save directory ancestors must not be junctions or symlinks.'
    }
}
$original = Join-Path $parent '46.fc3-taa-original'
$settings = Join-Path $env:LOCALAPPDATA 'Ubisoft Game Launcher\settings.yaml'

function Assert-SyncDisabled {
    $config = Get-Content -LiteralPath $settings -Raw
    if ($config -notmatch '(?m)^\s*syncsavegames:\s*false\s*$' -or
        $config -notmatch '(?m)^\s*offline:\s*true\s*$') {
        throw 'Ubisoft Connect must be in offline mode with cloud save sync disabled.'
    }
}

if ($Action -eq 'Check') {
    Assert-SyncDisabled
    foreach ($directory in @($active, $original)) {
        if (!(Test-Path -LiteralPath $directory -PathType Container) -or
            ((Get-Item -LiteralPath $directory).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Expected both the disposable save folder and the original save folder.'
        }
    }
} elseif ($Action -eq 'Begin') {
    Assert-SyncDisabled
    if (Test-Path -LiteralPath $original) { throw 'An isolated session already exists. Run End first.' }
    $files = @(Get-ChildItem -LiteralPath $active -Force)
    if (!$files.Count -or ($files | Where-Object { $_.PSIsContainer -or $_.Attributes -band [IO.FileAttributes]::ReparsePoint })) {
        throw 'Expected a flat save folder containing local files.'
    }
    if ((Get-Item -LiteralPath $active).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'The active save folder must not be a junction or symlink.'
    }
    if (!$PSCmdlet.ShouldProcess($active, 'Swap in a verified disposable copy')) { return }
    $staging = Join-Path $parent ('46.fc3-taa-copy-' + [guid]::NewGuid().ToString('N'))
    New-Item -Path $staging -ItemType Directory | Out-Null
    foreach ($file in $files) {
        $copy = Join-Path $staging $file.Name
        Copy-Item -LiteralPath $file.FullName -Destination $copy
        if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
            throw "Copy verification failed for $($file.Name). The real save folder is still active."
        }
    }
    Rename-Item -LiteralPath $active -NewName (Split-Path -Leaf $original)
    try {
        Rename-Item -LiteralPath $staging -NewName '46'
    } catch {
        Rename-Item -LiteralPath $original -NewName '46'
        throw
    }
    Write-Output "Disposable copy active. Originals are in $original"
} else {
    if (!(Test-Path -LiteralPath $original -PathType Container)) { throw 'No isolated save session exists.' }
    if (!$PSCmdlet.ShouldProcess($active, 'Archive the disposable copy and restore the original folder')) { return }
    $archive = '46.fc3-taa-disposable-' + [guid]::NewGuid().ToString('N')
    $hasCopy = Test-Path -LiteralPath $active
    if ($hasCopy) { Rename-Item -LiteralPath $active -NewName $archive }
    try {
        Rename-Item -LiteralPath $original -NewName '46'
    } catch {
        if ($hasCopy) { Rename-Item -LiteralPath (Join-Path $parent $archive) -NewName '46' }
        throw
    }
    Write-Output 'Original save folder restored.'
}
