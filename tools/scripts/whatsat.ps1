# Report the top-level window at a screen point: hwnd, pid, title, exstyle, child window.
#
#   pwsh -NoProfile -File tools/scripts/whatsat.ps1               # default point (714,302)
#   pwsh -NoProfile -File tools/scripts/whatsat.ps1 -X 100 -Y 200
#   pwsh -NoProfile -File tools/scripts/whatsat.ps1 -Help         # show this help
param([switch]$Help, [int]$X = 714, [int]$Y = 302)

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
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class W3 {
  [StructLayout(LayoutKind.Sequential)] public struct Pt { public int X, Y; }
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Pt p);
  [DllImport("user32.dll")] public static extern IntPtr ChildWindowFromPoint(IntPtr hParent, Pt p);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
}
"@
$p = New-Object W3+Pt
$p.X = $X; $p.Y = $Y
$h = [W3]::WindowFromPoint($p)
$sb = New-Object System.Text.StringBuilder 256
[W3]::GetWindowText($h, $sb, 256) | Out-Null
$procId = 0
[W3]::GetWindowThreadProcessId($h, [ref]$procId) | Out-Null
$ex = [W3]::GetWindowLong($h, -20)
"Topmost at ($X,$Y): hwnd=$h pid=$procId title=[$($sb.ToString())] exstyle=0x$($ex.ToString('X8'))"
$ch = [W3]::ChildWindowFromPoint($h, $p)
"Child: $ch"