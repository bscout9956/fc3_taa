# Click at absolute screen coordinates using SetCursorPos + mouse_event.
#
# input.ps1 -Mode mouse normalises through SendInput over SM_CXVIRTUALSCREEN,
# which is 4480 wide here (multi-monitor) while the game window sits at 0,0 on a
# 2048-wide primary; that path landed the click somewhere other than where
# SetCursorPos put the cursor, and the game opened a tips panel instead of the
# menu item. SetCursorPos was verified accurate, so position with it and click
# with mouse_event.
param(
    [int]$X,
    [int]$Y,
    [int]$DelayMs = 120
)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class ClickAt {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint data, IntPtr extra);
    public const uint DOWN = 0x0002, UP = 0x0004;
    public const uint MOVE = 0x0001;
    public static void Click(int x, int y, int delay) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(60);
        // Far Cry 3 reads raw input for menu hovering; SetCursorPos alone moves
        // the pointer without generating the input the game polls, so emit a raw
        // move to the same position first.
        mouse_event(MOVE | 0x0001, 0, 0, 0, IntPtr.Zero);
        System.Threading.Thread.Sleep(delay);
        mouse_event(DOWN, 0, 0, 0, IntPtr.Zero);
        System.Threading.Thread.Sleep(40);
        mouse_event(UP, 0, 0, 0, IntPtr.Zero);
    }
}
"@
[ClickAt]::Click($X, $Y, $DelayMs)
Write-Output "clicked at $X,$Y"