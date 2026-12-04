// SgLink 输入注入助手（Windows）。
//
// 为什么是 C#：Windows 自带 .NET Framework 4.0 的 csc.exe，无需 MSVC、无需
// 管理员权限即可编译出一个自包含的 exe。相比 Node 原生模块（需 MSVC）与
// koffi FFI（结构体对齐易错），C# 的 SendInput 互操作代码清晰且类型安全。
//
// 协议：stdin/stdout 上跑"长度前缀 JSON"。
//   请求  {"id":1,"cmd":"mouse","type":"move","x":0.5,"y":0.25}
//   应答  {"id":1,"ok":true}
//   错误  {"id":1,"ok":false,"error":"..."}
//
// 坐标约定：x/y 为归一化 [0,1]，相对**主显示器**。归一化让主控端不必知道
// 被控端分辨率（PRD FR-4.5），也便于多显示器场景后续扩展。
//
// 编译：
//   csc /nologo /target:exe /out:sglink-input.exe SgLinkInput.cs

using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace SgLink
{
    internal static class Program
    {
        private static readonly object WriteLock = new object();

        private static int Main(string[] args)
        {
            // --self-test：不注入，只验证本进程能加载并查询到显示器参数。
            if (args.Length > 0 && args[0] == "--self-test")
            {
                var size = ScreenSize();
                Console.WriteLine(
                    "{\"ok\":true,\"screen\":{\"width\":" + size.Width +
                    ",\"height\":" + size.Height + "}}");
                return 0;
            }

            // 每行一个 JSON 请求，逐条处理。
            string line;
            while ((line = Console.In.ReadLine()) != null)
            {
                if (line.Length == 0) continue;
                string response;
                try
                {
                    response = Handle(line);
                }
                catch (Exception ex)
                {
                    response = "{\"ok\":false,\"error\":" + Json.Quote(ex.Message) + "}";
                }
                lock (WriteLock)
                {
                    Console.Out.WriteLine(response);
                    Console.Out.Flush();
                }
            }
            return 0;
        }

        private static string Handle(string line)
        {
            var request = Json.ParseObject(line);
            object idValue;
            request.TryGetValue("id", out idValue);
            string id = Json.NumberToString(idValue);

            object cmdValue;
            if (!request.TryGetValue("cmd", out cmdValue) || !(cmdValue is string))
            {
                return Error(id, "missing cmd");
            }
            string cmd = (string)cmdValue;

            switch (cmd)
            {
                case "mouse":
                    return Mouse(request, id);
                case "key":
                    return Key(request, id);
                case "text":
                    return Text(request, id);
                case "scroll":
                    return Scroll(request, id);
                case "screen":
                    return Screen(id);
                case "ping":
                    return "{\"id\":" + id + ",\"ok\":true,\"pong\":true}";
                default:
                    return Error(id, "unknown cmd: " + cmd);
            }
        }

        // -------------------------------------------------------------------
        // 鼠标
        // -------------------------------------------------------------------

        private static string Mouse(Dictionary<string, object> request, string id)
        {
            string type = Json.GetString(request, "type", "move");
            double x = Json.GetDouble(request, "x", 0);
            double y = Json.GetDouble(request, "y", 0);
            int button = (int)Json.GetDouble(request, "button", 1);

            var size = ScreenSize();
            // 归一化 → 绝对像素，并夹到屏幕范围内，避免注入到屏幕外。
            int px = Clamp((int)Math.Round(x * (size.Width - 1)), 0, size.Width - 1);
            int py = Clamp((int)Math.Round(y * (size.Height - 1)), 0, size.Height - 1);

            switch (type)
            {
                case "move":
                    MoveTo(px, py, false);
                    break;
                case "down":
                    MoveTo(px, py, false);
                    Button(button, true);
                    break;
                case "up":
                    MoveTo(px, py, false);
                    Button(button, false);
                    break;
                default:
                    return Error(id, "unknown mouse type: " + type);
            }
            return Ok(id);
        }

        private static string Scroll(Dictionary<string, object> request, string id)
        {
            int delta = (int)Json.GetDouble(request, "delta", 0);
            // Windows 滚轮一格是 WHEEL_DELTA(120)；主控端传的是"格数"。
            var input = new INPUT
            {
                type = INPUT_MOUSE,
                mi = new MOUSEINPUT
                {
                    mouseData = delta * 120,
                    dwFlags = MOUSEEVENTF_WHEEL,
                },
            };
            Send(inputs: new[] { input });
            return Ok(id);
        }

        private static void MoveTo(int x, int y, bool relative)
        {
            var size = ScreenSize();
            // SendInput 的绝对坐标是 0..65535 的归一化值，覆盖整个虚拟屏幕。
            int nx = (int)Math.Round(x * 65535.0 / Math.Max(1, size.Width - 1));
            int ny = (int)Math.Round(y * 65535.0 / Math.Max(1, size.Height - 1));
            var input = new INPUT
            {
                type = INPUT_MOUSE,
                mi = new MOUSEINPUT
                {
                    dx = relative ? x : nx,
                    dy = relative ? y : ny,
                    dwFlags = relative
                        ? MOUSEEVENTF_MOVE
                        : MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                },
            };
            Send(inputs: new[] { input });
        }

        private static void Button(int button, bool down)
        {
            uint flag;
            int data = 0;
            switch (button)
            {
                case 1: flag = down ? MOUSEEVENTF_LEFTDOWN : MOUSEEVENTF_LEFTUP; break;
                case 2: flag = down ? MOUSEEVENTF_RIGHTDOWN : MOUSEEVENTF_RIGHTUP; break;
                case 4: flag = down ? MOUSEEVENTF_MIDDLEDOWN : MOUSEEVENTF_MIDDLEUP; break;
                case 8: // X1
                    flag = down ? MOUSEEVENTF_XDOWN : MOUSEEVENTF_XUP;
                    data = (int)XBUTTON1;
                    break;
                case 16: // X2
                    flag = down ? MOUSEEVENTF_XDOWN : MOUSEEVENTF_XUP;
                    data = (int)XBUTTON2;
                    break;
                default:
                    throw new ArgumentException("unknown button: " + button);
            }
            var input = new INPUT
            {
                type = INPUT_MOUSE,
                mi = new MOUSEINPUT { mouseData = data, dwFlags = flag },
            };
            Send(inputs: new[] { input });
        }

        // -------------------------------------------------------------------
        // 键盘
        // -------------------------------------------------------------------

        private static string Key(Dictionary<string, object> request, string id)
        {
            string type = Json.GetString(request, "type", "down");
            string code = Json.GetString(request, "code", "");
            if (code.Length == 0) return Error(id, "missing code");

            bool down = type == "down";
            ushort vk;
            bool extended;
            if (!VirtualKeys.TryResolve(code, out vk, out extended))
            {
                return Error(id, "unknown key code: " + code);
            }

            var input = new INPUT
            {
                type = INPUT_KEYBOARD,
                ki = new KEYBDINPUT
                {
                    wVk = vk,
                    wScan = 0,
                    dwFlags = (down ? 0u : KEYEVENTF_KEYUP) | (extended ? KEYEVENTF_EXTENDEDKEY : 0u),
                },
            };
            Send(inputs: new[] { input });
            return Ok(id);
        }

        private static string Text(Dictionary<string, object> request, string id)
        {
            string text = Json.GetString(request, "text", "");
            if (text.Length == 0) return Ok(id);

            // 用 KEYEVENTF_UNICODE 直接输入 UTF-16 码元，绕过键盘布局，
            // 因此中文/emoji 也能正确输入。代理对需要两个码元，逐个发送。
            var inputs = new List<INPUT>();
            foreach (char ch in text)
            {
                inputs.Add(new INPUT
                {
                    type = INPUT_KEYBOARD,
                    ki = new KEYBDINPUT
                    {
                        wVk = 0,
                        wScan = ch,
                        dwFlags = KEYEVENTF_UNICODE,
                    },
                });
                inputs.Add(new INPUT
                {
                    type = INPUT_KEYBOARD,
                    ki = new KEYBDINPUT
                    {
                        wVk = 0,
                        wScan = ch,
                        dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    },
                });
            }
            Send(inputs.ToArray());
            return Ok(id);
        }

        // -------------------------------------------------------------------
        // 屏幕信息
        // -------------------------------------------------------------------

        private static string Screen(string id)
        {
            var size = ScreenSize();
            return "{\"id\":" + id + ",\"ok\":true,\"width\":" + size.Width +
                   ",\"height\":" + size.Height + "}";
        }

        private static SIZE ScreenSize()
        {
            // SM_CXSCREEN / SM_CYSCREEN 返回主显示器的像素尺寸。
            int width = GetSystemMetrics(SM_CXSCREEN);
            int height = GetSystemMetrics(SM_CYSCREEN);
            // DPI 感知：不声明感知时 Windows 会对坐标做虚拟化，导致注入偏移。
            // 这里读物理像素，并假设进程已通过清单声明 DPI 感知。
            if (width <= 0) width = 1920;
            if (height <= 0) height = 1080;
            return new SIZE { Width = width, Height = height };
        }

        // -------------------------------------------------------------------
        // Win32
        // -------------------------------------------------------------------

        private const int INPUT_MOUSE = 0;
        private const int INPUT_KEYBOARD = 1;

        private const uint MOUSEEVENTF_MOVE = 0x0001;
        private const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
        private const uint MOUSEEVENTF_LEFTUP = 0x0004;
        private const uint MOUSEEVENTF_RIGHTDOWN = 0x0008;
        private const uint MOUSEEVENTF_RIGHTUP = 0x0010;
        private const uint MOUSEEVENTF_MIDDLEDOWN = 0x0020;
        private const uint MOUSEEVENTF_MIDDLEUP = 0x0040;
        private const uint MOUSEEVENTF_XDOWN = 0x0080;
        private const uint MOUSEEVENTF_XUP = 0x0100;
        private const uint MOUSEEVENTF_WHEEL = 0x0800;
        private const uint MOUSEEVENTF_ABSOLUTE = 0x8000;
        private const uint MOUSEEVENTF_VIRTUALDESK = 0x4000;

        private const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
        private const uint KEYEVENTF_KEYUP = 0x0002;
        private const uint KEYEVENTF_UNICODE = 0x0004;

        private const uint XBUTTON1 = 0x0001;
        private const uint XBUTTON2 = 0x0002;

        private const int SM_CXSCREEN = 0;
        private const int SM_CYSCREEN = 1;

        [StructLayout(LayoutKind.Sequential)]
        private struct SIZE
        {
            public int Width;
            public int Height;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct INPUT
        {
            public int type;
            public MOUSEINPUT mi;
            public KEYBDINPUT ki;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MOUSEINPUT
        {
            public int dx;
            public int dy;
            public int mouseData;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct KEYBDINPUT
        {
            public ushort wVk;
            public ushort wScan;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int nIndex);

        private static void Send(INPUT[] inputs)
        {
            if (inputs.Length == 0) return;
            uint sent = SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
            if (sent != inputs.Length)
            {
                int error = Marshal.GetLastWin32Error();
                // 0x5 = 拒绝访问（UIPI：目标窗口完整性级别更高，如 UAC 弹窗）。
                throw new InvalidOperationException(
                    error == 5
                        ? "注入被系统拒绝（目标窗口权限更高，无管理员权限时无法操作 UAC 提权窗口）"
                        : "SendInput 失败，Win32 错误码 " + error);
            }
        }

        private static int Clamp(int value, int min, int max)
        {
            if (value < min) return min;
            if (value > max) return max;
            return value;
        }

        private static string Ok(string id)
        {
            return "{\"id\":" + id + ",\"ok\":true}";
        }

        private static string Error(string id, string message)
        {
            return "{\"id\":" + id + ",\"ok\":false,\"error\":" + Json.Quote(message) + "}";
        }
    }

    /// <summary>浏览器 KeyboardEvent.code → Windows 虚拟键码。</summary>
    internal static class VirtualKeys
    {
        private static readonly Dictionary<string, ushort> Map =
            new Dictionary<string, ushort>(StringComparer.Ordinal)
            {
                // 字母
                { "KeyA", 0x41 }, { "KeyB", 0x42 }, { "KeyC", 0x43 }, { "KeyD", 0x44 },
                { "KeyE", 0x45 }, { "KeyF", 0x46 }, { "KeyG", 0x47 }, { "KeyH", 0x48 },
                { "KeyI", 0x49 }, { "KeyJ", 0x4A }, { "KeyK", 0x4B }, { "KeyL", 0x4C },
                { "KeyM", 0x4D }, { "KeyN", 0x4E }, { "KeyO", 0x4F }, { "KeyP", 0x50 },
                { "KeyQ", 0x51 }, { "KeyR", 0x52 }, { "KeyS", 0x53 }, { "KeyT", 0x54 },
                { "KeyU", 0x55 }, { "KeyV", 0x56 }, { "KeyW", 0x57 }, { "KeyX", 0x58 },
                { "KeyY", 0x59 }, { "KeyZ", 0x5A },
                // 数字
                { "Digit0", 0x30 }, { "Digit1", 0x31 }, { "Digit2", 0x32 }, { "Digit3", 0x33 },
                { "Digit4", 0x34 }, { "Digit5", 0x35 }, { "Digit6", 0x36 }, { "Digit7", 0x37 },
                { "Digit8", 0x38 }, { "Digit9", 0x39 },
                { "Numpad0", 0x60 }, { "Numpad1", 0x61 }, { "Numpad2", 0x62 }, { "Numpad3", 0x63 },
                { "Numpad4", 0x64 }, { "Numpad5", 0x65 }, { "Numpad6", 0x66 }, { "Numpad7", 0x67 },
                { "Numpad8", 0x68 }, { "Numpad9", 0x69 },
                { "NumpadMultiply", 0x6A }, { "NumpadAdd", 0x6B }, { "NumpadSubtract", 0x6D },
                { "NumpadDecimal", 0x6E }, { "NumpadDivide", 0x6F },
                // 功能键
                { "F1", 0x70 }, { "F2", 0x71 }, { "F3", 0x72 }, { "F4", 0x73 },
                { "F5", 0x74 }, { "F6", 0x75 }, { "F7", 0x76 }, { "F8", 0x77 },
                { "F9", 0x78 }, { "F10", 0x79 }, { "F11", 0x7A }, { "F12", 0x7B },
                // 控制键
                { "Enter", 0x0D }, { "NumpadEnter", 0x0D },
                { "Escape", 0x1B }, { "Tab", 0x09 }, { "Backspace", 0x08 },
                { "Space", 0x20 }, { "CapsLock", 0x14 },
                { "ShiftLeft", 0xA0 }, { "ShiftRight", 0xA1 },
                { "ControlLeft", 0xA2 }, { "ControlRight", 0xA3 },
                { "AltLeft", 0xA4 }, { "AltRight", 0xA5 },
                { "MetaLeft", 0x5B }, { "MetaRight", 0x5C },
                { "ContextMenu", 0x5D },
                // 编辑与导航
                { "Insert", 0x2D }, { "Delete", 0x2E }, { "Home", 0x24 }, { "End", 0x23 },
                { "PageUp", 0x21 }, { "PageDown", 0x22 },
                { "ArrowLeft", 0x25 }, { "ArrowUp", 0x26 }, { "ArrowRight", 0x27 },
                { "ArrowDown", 0x28 },
                { "PrintScreen", 0x2C }, { "ScrollLock", 0x91 }, { "Pause", 0x13 },
                { "NumLock", 0x90 },
                // 标点（US 布局的 OEM 键）
                { "Minus", 0xBD }, { "Equal", 0xBB },
                { "BracketLeft", 0xDB }, { "BracketRight", 0xDD },
                { "Backslash", 0xDC }, { "Semicolon", 0xBA }, { "Quote", 0xDE },
                { "Backquote", 0xC0 }, { "Comma", 0xBC }, { "Period", 0xBE },
                { "Slash", 0xBF },
            };

        /// <summary>需要 EXTENDEDKEY 标志的键（右侧 Alt/Ctrl、方向键等）。</summary>
        private static readonly HashSet<string> Extended =
            new HashSet<string>(StringComparer.Ordinal)
            {
                "ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown",
                "Home", "End", "PageUp", "PageDown", "Insert", "Delete",
                "NumpadDivide", "NumpadEnter", "ControlRight", "AltRight",
                "MetaLeft", "MetaRight", "PrintScreen", "NumLock",
            };

        public static bool TryResolve(string code, out ushort vk, out bool extended)
        {
            extended = Extended.Contains(code);
            return Map.TryGetValue(code, out vk);
        }
    }

    /// <summary>
    /// 极简 JSON：只支持本协议需要的对象/字符串/数字/布尔/null。
    /// 不引入外部依赖，保证单文件即可编译。
    /// </summary>
    internal static class Json
    {
        public static Dictionary<string, object> ParseObject(string text)
        {
            int index = 0;
            var value = ParseValue(text, ref index);
            var map = value as Dictionary<string, object>;
            if (map == null) throw new FormatException("expected a JSON object");
            return map;
        }

        public static string GetString(Dictionary<string, object> map, string key, string fallback)
        {
            object value;
            if (map.TryGetValue(key, out value) && value is string) return (string)value;
            return fallback;
        }

        public static double GetDouble(Dictionary<string, object> map, string key, double fallback)
        {
            object value;
            if (map.TryGetValue(key, out value) && value is double) return (double)value;
            return fallback;
        }

        public static string Quote(string text)
        {
            var builder = new StringBuilder(text.Length + 2);
            builder.Append('"');
            foreach (char ch in text)
            {
                switch (ch)
                {
                    case '"': builder.Append("\\\""); break;
                    case '\\': builder.Append("\\\\"); break;
                    case '\n': builder.Append("\\n"); break;
                    case '\r': builder.Append("\\r"); break;
                    case '\t': builder.Append("\\t"); break;
                    default:
                        if (ch < 0x20) builder.Append("\\u").Append(((int)ch).ToString("x4"));
                        else builder.Append(ch);
                        break;
                }
            }
            builder.Append('"');
            return builder.ToString();
        }

        public static string NumberToString(object value)
        {
            if (value is double)
            {
                double d = (double)value;
                if (Math.Abs(d - Math.Round(d)) < 1e-9) return ((long)Math.Round(d)).ToString(CultureInfo.InvariantCulture);
                return d.ToString(CultureInfo.InvariantCulture);
            }
            return "null";
        }

        private static object ParseValue(string text, ref int index)
        {
            SkipWhitespace(text, ref index);
            if (index >= text.Length) throw new FormatException("unexpected end of JSON");
            char ch = text[index];
            switch (ch)
            {
                case '{': return ParseMap(text, ref index);
                case '[': return ParseArray(text, ref index);
                case '"': return ParseString(text, ref index);
                case 't': Expect(text, ref index, "true"); return true;
                case 'f': Expect(text, ref index, "false"); return false;
                case 'n': Expect(text, ref index, "null"); return null;
                default: return ParseNumber(text, ref index);
            }
        }

        private static Dictionary<string, object> ParseMap(string text, ref int index)
        {
            var map = new Dictionary<string, object>(StringComparer.Ordinal);
            index++; // {
            SkipWhitespace(text, ref index);
            if (index < text.Length && text[index] == '}') { index++; return map; }
            for (;;)
            {
                SkipWhitespace(text, ref index);
                string key = ParseString(text, ref index);
                SkipWhitespace(text, ref index);
                if (index >= text.Length || text[index] != ':') throw new FormatException("expected ':'");
                index++;
                map[key] = ParseValue(text, ref index);
                SkipWhitespace(text, ref index);
                if (index >= text.Length) throw new FormatException("unterminated object");
                if (text[index] == ',') { index++; continue; }
                if (text[index] == '}') { index++; return map; }
                throw new FormatException("expected ',' or '}'");
            }
        }

        private static List<object> ParseArray(string text, ref int index)
        {
            var list = new List<object>();
            index++; // [
            SkipWhitespace(text, ref index);
            if (index < text.Length && text[index] == ']') { index++; return list; }
            for (;;)
            {
                list.Add(ParseValue(text, ref index));
                SkipWhitespace(text, ref index);
                if (index >= text.Length) throw new FormatException("unterminated array");
                if (text[index] == ',') { index++; continue; }
                if (text[index] == ']') { index++; return list; }
                throw new FormatException("expected ',' or ']'");
            }
        }

        private static string ParseString(string text, ref int index)
        {
            if (index >= text.Length || text[index] != '"') throw new FormatException("expected string");
            index++;
            var builder = new StringBuilder();
            while (index < text.Length)
            {
                char ch = text[index++];
                if (ch == '"') return builder.ToString();
                if (ch != '\\') { builder.Append(ch); continue; }
                if (index >= text.Length) break;
                char escape = text[index++];
                switch (escape)
                {
                    case '"': builder.Append('"'); break;
                    case '\\': builder.Append('\\'); break;
                    case '/': builder.Append('/'); break;
                    case 'b': builder.Append('\b'); break;
                    case 'f': builder.Append('\f'); break;
                    case 'n': builder.Append('\n'); break;
                    case 'r': builder.Append('\r'); break;
                    case 't': builder.Append('\t'); break;
                    case 'u':
                        if (index + 4 > text.Length) throw new FormatException("bad \\u escape");
                        builder.Append((char)Convert.ToInt32(text.Substring(index, 4), 16));
                        index += 4;
                        break;
                    default: throw new FormatException("bad escape: \\" + escape);
                }
            }
            throw new FormatException("unterminated string");
        }

        private static double ParseNumber(string text, ref int index)
        {
            int start = index;
            while (index < text.Length && "-+.eE0123456789".IndexOf(text[index]) >= 0) index++;
            if (index == start) throw new FormatException("expected number");
            return double.Parse(text.Substring(start, index - start), CultureInfo.InvariantCulture);
        }

        private static void Expect(string text, ref int index, string literal)
        {
            if (string.CompareOrdinal(text, index, literal, 0, literal.Length) != 0)
            {
                throw new FormatException("expected " + literal);
            }
            index += literal.Length;
        }

        private static void SkipWhitespace(string text, ref int index)
        {
            while (index < text.Length && char.IsWhiteSpace(text[index])) index++;
        }
    }
}
