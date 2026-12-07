param(
    [ValidateSet("key","mouse","move","focus")] [string]$Mode = "key",
    [string]$Keys = "",          # key mode: comma-separated VK names or hex, e.g. "DOWN,RETURN" or "0x28,0x0D"
    [int]$DelayMs = 150,
    [int]$X = 0, [int]$Y = 0,   # mouse mode: absolute screen coords
    [ValidateSet("left","right")] [string]$Button = "left",
    [int]$DX = 0, [int]$DY = 0, # move mode: relative mouse delta per step
    [int]$Steps = 1,            # move mode: repeat count (call repeatedly for continuous look)
    [int]$ProcId = 0            # window to focus first; 0 = skip focus
)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Input {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, IntPtr dwExtraInfo);
    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT { public uint type; public INPUTUNION U; }
    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
    public const uint INPUT_MOUSE = 0, INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint MOUSEEVENTF_LEFTDOWN = 0x0002, MOUSEEVENTF_LEFTUP = 0x0004;
    public const uint MOUSEEVENTF_RIGHTDOWN = 0x0008, MOUSEEVENTF_RIGHTUP = 0x0010;
    public const uint MOUSEEVENTF_ABSOLUTE = 0x8000, MOUSEEVENTF_VIRTUALDESK = 0x4000;

    public static void MoveAbs(int x, int y) {
        int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77);
        int vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
        INPUT[] inp = new INPUT[1];
        inp[0].type = INPUT_MOUSE;
        inp[0].U.mi.dx = (x - vx) * 65535 / vw;
        inp[0].U.mi.dy = (y - vy) * 65535 / vh;
        inp[0].U.mi.dwFlags = 0x0001 | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }
    public static void MoveRel(int dx, int dy) {
        INPUT[] inp = new INPUT[1];
        inp[0].type = INPUT_MOUSE;
        inp[0].U.mi.dx = dx; inp[0].U.mi.dy = dy;
        inp[0].U.mi.dwFlags = 0x0001;
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }
    public static void Click(uint down, uint up) {
        INPUT[] inp = new INPUT[2];
        inp[0].type = INPUT_MOUSE; inp[0].U.mi.dwFlags = down;
        inp[1].type = INPUT_MOUSE; inp[1].U.mi.dwFlags = up;
        SendInput(2, inp, Marshal.SizeOf(typeof(INPUT)));
    }

    public static void FocusWindow(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero) return;
        IntPtr fg = GetForegroundWindow();
        uint fgPid, curTid;
        GetWindowThreadProcessId(fg, out fgPid);
        curTid = GetCurrentThreadId();
        if (fg != hWnd) {
            AttachThreadInput(curTid, fgPid, true);
            ShowWindow(hWnd, 9); // SW_RESTORE
            SetForegroundWindow(hWnd);
            AttachThreadInput(curTid, fgPid, false);
        }
    }
    public static void SendKey(ushort vk) {
        INPUT[] inp = new INPUT[2];
        inp[0].type = INPUT_KEYBOARD; inp[0].U.ki.wVk = vk;
        inp[1].type = INPUT_KEYBOARD; inp[1].U.ki.wVk = vk; inp[1].U.ki.dwFlags = KEYEVENTF_KEYUP;
        SendInput(2, inp, Marshal.SizeOf(typeof(INPUT)));
    }
}
"@

if ($ProcId -gt 0) {
    $proc = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
    if ($null -eq $proc -or $proc.MainWindowHandle -eq 0) { Write-Error "No window for PID $ProcId"; exit 1 }
    [Input]::FocusWindow($proc.MainWindowHandle) | Out-Null
    Start-Sleep -Milliseconds 400
}

$script:VKMap = @{
    "UP"=0x26; "DOWN"=0x28; "LEFT"=0x25; "RIGHT"=0x27
    "RETURN"=0x0D; "ENTER"=0x0D; "ESCAPE"=0x1B; "ESC"=0x1B
    "SPACE"=0x20; "TAB"=0x09; "BACK"=0x08; "DELETE"=0x2E
    "W"=0x57; "A"=0x41; "S"=0x53; "D"=0x44; "E"=0x45; "Q"=0x51; "F"=0x46
    "SHIFT"=0x10; "CONTROL"=0x11; "ALT"=0x12
}

switch ($Mode) {
    "key" {
        foreach ($k in $Keys.Split(",")) {
            $k = $k.Trim()
            if ($k -match "^0x") { $vk = [Convert]::ToUInt16($k, 16) }
            else { $vk = $script:VKMap[$k.ToUpper()] }
            if ($null -eq $vk) { Write-Error "Unknown key: $k"; exit 1 }
            [Input]::SendKey($vk)
            Start-Sleep -Milliseconds $DelayMs
        }
        Write-Output "Sent keys: $Keys"
    }
    "mouse" {
        [Input]::MoveAbs($X, $Y)
        Start-Sleep -Milliseconds 150
        if ($Button -eq "left") {
            [Input]::Click([Input]::MOUSEEVENTF_LEFTDOWN, [Input]::MOUSEEVENTF_LEFTUP)
        } else {
            [Input]::Click([Input]::MOUSEEVENTF_RIGHTDOWN, [Input]::MOUSEEVENTF_RIGHTUP)
        }
        Write-Output "Clicked $Button at $X,$Y"
    }
    "move" {
        # Relative cursor movement via SendInput (generates raw input = camera look).
        for ($i = 0; $i -lt $Steps; $i++) {
            [Input]::MoveRel($DX, $DY)
            Start-Sleep -Milliseconds 25
        }
        Write-Output "Moved mouse ${Steps}x by $DX,$DY"
    }
    "focus" {
        if ($ProcId -gt 0) {
            $p = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
            $fg = [Input]::GetForegroundWindow()
            Write-Output ("Focused PID {0}; foreground==game: {1}" -f $ProcId, ($fg -eq $p.MainWindowHandle))
        }
    }
}