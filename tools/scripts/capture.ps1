# Capture a screenshot of the Far Cry window (or a specific process's window) to PNG.
#
#   pwsh -NoProfile -File tools/scripts/capture.ps1                 # first window titled *Far Cry*
#   pwsh -NoProfile -File tools/scripts/capture.ps1 -ProcId 17416   # a specific process's window
#   pwsh -NoProfile -File tools/scripts/capture.ps1 -OutFile evidence\capture.png
#   pwsh -NoProfile -File tools/scripts/capture.ps1 -Help           # show this help
param(
    [switch]$Help,
    [string]$OutFile = "C:\vibedev\fc3_taa\evidence\capture.png",
    [int]$ProcId = 0
)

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
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

if ($ProcId -gt 0) {
    $proc = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
    if ($null -eq $proc -or $proc.MainWindowHandle -eq 0) { Write-Error "No window for PID $ProcId"; exit 1 }
    $hwnd = $proc.MainWindowHandle
} else {
    $hwnd = (Get-Process | Where-Object { $_.MainWindowTitle -like "*Far Cry*" } | Select-Object -First 1).MainWindowHandle
    if ($hwnd -eq 0) { Write-Error "No Far Cry window found"; exit 1 }
}

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

# Without DPI awareness GetWindowRect returns logical pixels (2048x1152 at 125%
# scaling) and CopyFromScreen downscales the physical content into that bitmap.
# Per-monitor v2 awareness makes the rect and the copy physical pixels (2560x1440).
[WinCap]::SetProcessDpiAwarenessContext([IntPtr]-4) | Out-Null

$rect = New-Object WinCap+RECT
[WinCap]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
$w = $rect.Right - $rect.Left
$h = $rect.Bottom - $rect.Top
if ($w -le 0 -or $h -le 0) { Write-Error "Bad window rect"; exit 1 }

$bmp = New-Object System.Drawing.Bitmap $w, $h
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size $w, $h))
$g.Dispose()
$bmp.Save($OutFile, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Write-Output "Saved $OutFile (${w}x${h})"