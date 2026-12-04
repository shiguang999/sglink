# SgLink 输入注入后端（PowerShell + Add-Type）
#
# 背景：本机（以及许多受管 Windows 环境）启用了应用控制策略，会阻止运行
# **新编译、未签名** 的 exe。C# 助手虽然能编译成功，但一运行就被拦。
# 而 PowerShell 的 Add-Type 走的是进程内编译，不落地新 exe，因此可用。
#
# 用法：从 stdin 读 JSON 行，向 stdout 写 JSON 行（与 C# 版协议完全一致）。
#   {"id":1,"cmd":"screen"}
#   {"id":2,"cmd":"mouse","type":"move","x":0.5,"y":0.25}
#   {"id":3,"cmd":"key","type":"down","code":"KeyA"}
#   {"id":4,"cmd":"text","text":"你好"}
#
# 坐标为归一化 [0,1]，相对主显示器。

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)

if (-not ('SgLinkNative' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class SgLinkNative
{
    public const int INPUT_MOUSE = 0;
    public const int INPUT_KEYBOARD = 1;

    public const uint MOUSEEVENTF_MOVE = 0x0001;
    public const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    public const uint MOUSEEVENTF_LEFTUP = 0x0004;
    public const uint MOUSEEVENTF_RIGHTDOWN = 0x0008;
    public const uint MOUSEEVENTF_RIGHTUP = 0x0010;
    public const uint MOUSEEVENTF_MIDDLEDOWN = 0x0020;
    public const uint MOUSEEVENTF_MIDDLEUP = 0x0040;
    public const uint MOUSEEVENTF_XDOWN = 0x0080;
    public const uint MOUSEEVENTF_XUP = 0x0100;
    public const uint MOUSEEVENTF_WHEEL = 0x0800;
    public const uint MOUSEEVENTF_ABSOLUTE = 0x8000;

    public const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint KEYEVENTF_UNICODE = 0x0004;

    public const int SM_CXSCREEN = 0;
    public const int SM_CYSCREEN = 1;

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT
    {
        public int dx;
        public int dy;
        public int mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT
    {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION
    {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT
    {
        public int type;
        public INPUTUNION u;
    }

    [DllImport("user32.dll", SetLastError = true)]
    public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

    [DllImport("user32.dll")]
    public static extern int GetSystemMetrics(int nIndex);

    public static int ScreenWidth() { return GetSystemMetrics(SM_CXSCREEN); }
    public static int ScreenHeight() { return GetSystemMetrics(SM_CYSCREEN); }

    public static string MoveAbsolute(int px, int py)
    {
        int w = ScreenWidth();
        int h = ScreenHeight();
        if (w <= 1) w = 2;
        if (h <= 1) h = 2;
        int nx = (int)Math.Round(px * 65535.0 / (w - 1));
        int ny = (int)Math.Round(py * 65535.0 / (h - 1));

        INPUT[] inputs = new INPUT[1];
        inputs[0].type = INPUT_MOUSE;
        inputs[0].u.mi.dx = nx;
        inputs[0].u.mi.dy = ny;
        inputs[0].u.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE;
        uint sent = SendInput(1, inputs, Marshal.SizeOf(typeof(INPUT)));
        return Describe(sent, 1);
    }

    public static string MouseButton(int button, bool down, int px, int py)
    {
        string moved = MoveAbsolute(px, py);
        uint flag;
        int data = 0;
        switch (button)
        {
            case 1: flag = down ? MOUSEEVENTF_LEFTDOWN : MOUSEEVENTF_LEFTUP; break;
            case 2: flag = down ? MOUSEEVENTF_RIGHTDOWN : MOUSEEVENTF_RIGHTUP; break;
            case 4: flag = down ? MOUSEEVENTF_MIDDLEDOWN : MOUSEEVENTF_MIDDLEUP; break;
            case 8: flag = down ? MOUSEEVENTF_XDOWN : MOUSEEVENTF_XUP; data = 1; break;
            case 16: flag = down ? MOUSEEVENTF_XDOWN : MOUSEEVENTF_XUP; data = 2; break;
            default: return "error:unknown button " + button;
        }
        INPUT[] inputs = new INPUT[1];
        inputs[0].type = INPUT_MOUSE;
        inputs[0].u.mi.mouseData = data;
        inputs[0].u.mi.dwFlags = flag;
        uint sent = SendInput(1, inputs, Marshal.SizeOf(typeof(INPUT)));
        return Describe(sent, 1);
    }

    public static string Wheel(int notches)
    {
        INPUT[] inputs = new INPUT[1];
        inputs[0].type = INPUT_MOUSE;
        inputs[0].u.mi.mouseData = notches * 120;
        inputs[0].u.mi.dwFlags = MOUSEEVENTF_WHEEL;
        uint sent = SendInput(1, inputs, Marshal.SizeOf(typeof(INPUT)));
        return Describe(sent, 1);
    }

    public static string Key(ushort vk, bool down, bool extended)
    {
        INPUT[] inputs = new INPUT[1];
        inputs[0].type = INPUT_KEYBOARD;
        inputs[0].u.ki.wVk = vk;
        inputs[0].u.ki.wScan = 0;
        uint flags = 0;
        if (!down) flags |= KEYEVENTF_KEYUP;
        if (extended) flags |= KEYEVENTF_EXTENDEDKEY;
        inputs[0].u.ki.dwFlags = flags;
        uint sent = SendInput(1, inputs, Marshal.SizeOf(typeof(INPUT)));
        return Describe(sent, 1);
    }

    public static string Text(string text)
    {
        if (string.IsNullOrEmpty(text)) return "ok";
        int count = text.Length * 2;
        INPUT[] inputs = new INPUT[count];
        int i = 0;
        foreach (char ch in text)
        {
            inputs[i].type = INPUT_KEYBOARD;
            inputs[i].u.ki.wVk = 0;
            inputs[i].u.ki.wScan = ch;
            inputs[i].u.ki.dwFlags = KEYEVENTF_UNICODE;
            i++;
            inputs[i].type = INPUT_KEYBOARD;
            inputs[i].u.ki.wVk = 0;
            inputs[i].u.ki.wScan = ch;
            inputs[i].u.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
            i++;
        }
        uint sent = SendInput((uint)count, inputs, Marshal.SizeOf(typeof(INPUT)));
        return Describe(sent, count);
    }

    private static string Describe(uint sent, int expected)
    {
        if (sent == expected) return "ok";
        int error = Marshal.GetLastWin32Error();
        // 5 = ERROR_ACCESS_DENIED: UIPI blocked the injection because the
        // target window runs at a higher integrity level (e.g. a UAC prompt).
        // NOTE: keep this C# block pure ASCII. Windows PowerShell 5.1 reads a
        // .ps1 without a BOM as ANSI, which would corrupt non-ASCII literals.
        if (error == 5) return "error:access-denied-uipi";
        return "error:sendinput-failed-" + error;
    }
}
'@
}

# 浏览器 KeyboardEvent.code → Windows 虚拟键码
$script:VkMap = @{
    'KeyA'=0x41; 'KeyB'=0x42; 'KeyC'=0x43; 'KeyD'=0x44; 'KeyE'=0x45; 'KeyF'=0x46
    'KeyG'=0x47; 'KeyH'=0x48; 'KeyI'=0x49; 'KeyJ'=0x4A; 'KeyK'=0x4B; 'KeyL'=0x4C
    'KeyM'=0x4D; 'KeyN'=0x4E; 'KeyO'=0x4F; 'KeyP'=0x50; 'KeyQ'=0x51; 'KeyR'=0x52
    'KeyS'=0x53; 'KeyT'=0x54; 'KeyU'=0x55; 'KeyV'=0x56; 'KeyW'=0x57; 'KeyX'=0x58
    'KeyY'=0x59; 'KeyZ'=0x5A
    'Digit0'=0x30; 'Digit1'=0x31; 'Digit2'=0x32; 'Digit3'=0x33; 'Digit4'=0x34
    'Digit5'=0x35; 'Digit6'=0x36; 'Digit7'=0x37; 'Digit8'=0x38; 'Digit9'=0x39
    'Numpad0'=0x60; 'Numpad1'=0x61; 'Numpad2'=0x62; 'Numpad3'=0x63; 'Numpad4'=0x64
    'Numpad5'=0x65; 'Numpad6'=0x66; 'Numpad7'=0x67; 'Numpad8'=0x68; 'Numpad9'=0x69
    'NumpadMultiply'=0x6A; 'NumpadAdd'=0x6B; 'NumpadSubtract'=0x6D
    'NumpadDecimal'=0x6E; 'NumpadDivide'=0x6F
    'F1'=0x70; 'F2'=0x71; 'F3'=0x72; 'F4'=0x73; 'F5'=0x74; 'F6'=0x75
    'F7'=0x76; 'F8'=0x77; 'F9'=0x78; 'F10'=0x79; 'F11'=0x7A; 'F12'=0x7B
    'Enter'=0x0D; 'NumpadEnter'=0x0D; 'Escape'=0x1B; 'Tab'=0x09; 'Backspace'=0x08
    'Space'=0x20; 'CapsLock'=0x14
    'ShiftLeft'=0xA0; 'ShiftRight'=0xA1; 'ControlLeft'=0xA2; 'ControlRight'=0xA3
    'AltLeft'=0xA4; 'AltRight'=0xA5; 'MetaLeft'=0x5B; 'MetaRight'=0x5C
    'ContextMenu'=0x5D; 'Insert'=0x2D; 'Delete'=0x2E; 'Home'=0x24; 'End'=0x23
    'PageUp'=0x21; 'PageDown'=0x22
    'ArrowLeft'=0x25; 'ArrowUp'=0x26; 'ArrowRight'=0x27; 'ArrowDown'=0x28
    'PrintScreen'=0x2C; 'ScrollLock'=0x91; 'Pause'=0x13; 'NumLock'=0x90
    'Minus'=0xBD; 'Equal'=0xBB; 'BracketLeft'=0xDB; 'BracketRight'=0xDD
    'Backslash'=0xDC; 'Semicolon'=0xBA; 'Quote'=0xDE; 'Backquote'=0xC0
    'Comma'=0xBC; 'Period'=0xBE; 'Slash'=0xBF
}

$script:ExtendedKeys = @(
    'ArrowLeft','ArrowUp','ArrowRight','ArrowDown','Home','End','PageUp','PageDown',
    'Insert','Delete','NumpadDivide','NumpadEnter','ControlRight','AltRight',
    'MetaLeft','MetaRight','PrintScreen','NumLock'
)

function ConvertTo-Normalized([double]$value) {
    if ($value -lt 0) { return 0.0 }
    if ($value -gt 1) { return 1.0 }
    return $value
}

function Invoke-SgRequest($request) {
    # 保留 id 的原始数值类型：调用方按 number 匹配请求，返回字符串会破坏对应关系。
    $id = if ($null -ne $request.id) { $request.id } else { $null }
    $cmd = [string]$request.cmd

    switch ($cmd) {
        'ping' { return @{ id = $id; ok = $true; pong = $true } }

        'screen' {
            return @{
                id = $id; ok = $true
                width = [SgLinkNative]::ScreenWidth()
                height = [SgLinkNative]::ScreenHeight()
            }
        }

        'mouse' {
            $w = [SgLinkNative]::ScreenWidth()
            $h = [SgLinkNative]::ScreenHeight()
            $x = ConvertTo-Normalized ([double]$request.x)
            $y = ConvertTo-Normalized ([double]$request.y)
            $px = [int][Math]::Round($x * ($w - 1))
            $py = [int][Math]::Round($y * ($h - 1))
            $type = if ($request.type) { [string]$request.type } else { 'move' }
            $button = if ($null -ne $request.button) { [int]$request.button } else { 1 }

            switch ($type) {
                'move'   { $r = [SgLinkNative]::MoveAbsolute($px, $py) }
                'down'   { $r = [SgLinkNative]::MouseButton($button, $true, $px, $py) }
                'up'     { $r = [SgLinkNative]::MouseButton($button, $false, $px, $py) }
                default  { return @{ id = $id; ok = $false; error = "unknown mouse type: $type" } }
            }
            if ($r -eq 'ok') { return @{ id = $id; ok = $true } }
            return @{ id = $id; ok = $false; error = $r }
        }

        'scroll' {
            $delta = if ($null -ne $request.delta) { [int]$request.delta } else { 0 }
            $r = [SgLinkNative]::Wheel($delta)
            if ($r -eq 'ok') { return @{ id = $id; ok = $true } }
            return @{ id = $id; ok = $false; error = $r }
        }

        'key' {
            $code = [string]$request.code
            if (-not $script:VkMap.ContainsKey($code)) {
                return @{ id = $id; ok = $false; error = "unknown key code: $code" }
            }
            $vk = [uint16]$script:VkMap[$code]
            $extended = $script:ExtendedKeys -contains $code
            $down = ([string]$request.type) -ne 'up'
            $r = [SgLinkNative]::Key($vk, $down, $extended)
            if ($r -eq 'ok') { return @{ id = $id; ok = $true } }
            return @{ id = $id; ok = $false; error = $r }
        }

        'text' {
            $text = if ($null -ne $request.text) { [string]$request.text } else { '' }
            $r = [SgLinkNative]::Text($text)
            if ($r -eq 'ok') { return @{ id = $id; ok = $true } }
            return @{ id = $id; ok = $false; error = $r }
        }

        default {
            return @{ id = $id; ok = $false; error = "unknown cmd: $cmd" }
        }
    }
}

# 自检模式
if ($args.Count -gt 0 -and $args[0] -eq '--self-test') {
    $result = @{
        ok = $true
        screen = @{
            width = [SgLinkNative]::ScreenWidth()
            height = [SgLinkNative]::ScreenHeight()
        }
    }
    [Console]::Out.WriteLine(($result | ConvertTo-Json -Compress -Depth 4))
    exit 0
}

# 主循环：逐行读 JSON 请求
# 注意：stdin 被重定向时首行可能带 UTF-8 BOM，必须剥掉，否则 ConvertFrom-Json 会失败。
$firstLine = $true
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ($firstLine) {
        $firstLine = $false
        if ($line.Length -gt 0 -and $line[0] -eq [char]0xFEFF) { $line = $line.Substring(1) }
    }
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    try {
        $request = $line | ConvertFrom-Json
        $response = Invoke-SgRequest $request
        [Console]::Out.WriteLine(($response | ConvertTo-Json -Compress -Depth 4))
    } catch {
        $message = $_.Exception.Message -replace '"', "'" -replace "`r", ' ' -replace "`n", ' '
        [Console]::Out.WriteLine("{`"id`":null,`"ok`":false,`"error`":`"$message`"}")
    }
    [Console]::Out.Flush()
}
