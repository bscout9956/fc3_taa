# List Application Error events for the last N hours: time, app, faulting module, exception.
param([int]$Hours = 24)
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