# Hold a key down long enough for the proxy's 20 ms GetAsyncKeyState poll to
# observe it. input.ps1 -Mode key sends key-down and key-up in one SendInput
# batch, so the async key state is never seen pressed and the marker thread
# misses the press entirely — that is why an automated F10 produced no MARKER
# line while a human press always did.
param(
    [string]$Key = "0x79",   # VK_F10
    [int]$HoldMs = 400
)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class HoldKey {
    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT { public uint type; public INPUTUNION U; }
    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] a, int cb);
    public static void Hold(ushort vk, int ms) {
        int sz = Marshal.SizeOf(typeof(INPUT));
        INPUT[] down = new INPUT[1]; down[0].type = 1; down[0].U.ki.wVk = vk;
        INPUT[] up = new INPUT[1]; up[0].type = 1; up[0].U.ki.wVk = vk; up[0].U.ki.dwFlags = 2;
        SendInput(1, down, sz);
        System.Threading.Thread.Sleep(ms);
        SendInput(1, up, sz);
    }
}
"@
$vk = [Convert]::ToUInt16($Key, 16)
[HoldKey]::Hold($vk, $HoldMs)
Write-Output "held $Key for ${HoldMs}ms"