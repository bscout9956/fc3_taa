# List Application Error events for the last N hours: time, app, faulting module, exception.
#
#   pwsh -NoProfile -File tools/scripts/crashlog.ps1             # last 24 hours (default)
#   pwsh -NoProfile -File tools/scripts/crashlog.ps1 -Hours 6    # last 6 hours
#   pwsh -NoProfile -File tools/scripts/crashlog.ps1 -Help       # show this help
param([switch]$Help, [int]$Hours = 24)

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
$ev = Get-WinEvent -FilterHashtable @{
    LogName      = 'Application'
    ProviderName = 'Application Error'
    StartTime    = (Get-Date).AddHours(-$Hours)
} -ErrorAction SilentlyContinue

foreach ($e in $ev) {
    $m = $e.Message
    $app    = if ($m -match 'Faulting application name: (.+)') { $Matches[1] } else { '?' }
    $mod    = if ($m -match 'Faulting module name: (.+)')     { $Matches[1] } else { '?' }
    $exc    = if ($m -match 'Exception code: (0x[0-9A-Fa-f]+)') { $Matches[1] } else { '?' }
    $off    = if ($m -match 'Fault offset: (0x[0-9A-Fa-f]+)')   { $Matches[1] } else { '?' }
    "{0}  {1,-24} module={2,-28} exc={3} off={4}" -f $e.TimeCreated.ToString('MM-dd HH:mm:ss'), $app, $mod, $exc, $off
}
"--- total: $($ev.Count) events in last $Hours h ---"