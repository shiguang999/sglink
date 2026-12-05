//go:build windows

package ui

import (
	"os"
	"path/filepath"
	"strings"
)

const configFileName = "mxpy_rd_config.ini"

const defaultConfigTemplate = `; LAN Remote Assistance 配置文件
; 修改后重启程序生效；命令行参数（-port/-password/-host/-peer）优先级更高。
;
; 注意：password 是明文保存的。如果这台电脑有其他用户或共享账户，
; 建议使用 auto_password = true（每次启动随机生成），或者用文件权限限制读取。

[host]
; true  = 每次启动随机生成密码（默认）
; false = 使用下面的 password
auto_password = true

; auto_password = false 时生效，至少 6 位
password =

; 被控端监听端口
port = 9527

; 是否允许对方控制鼠标和键盘
allow_control = true

; 是否允许同步文本剪贴板
allow_clipboard = true

; 是否允许对方听到本机声音（v1.19，默认 true）。连接浮窗的「声音」可临时开关
allow_audio = true
; 对方在听本机声音时本机扬声器静音，断开后恢复（默认 false）
mute_local = false

; 是否允许对方开启「隐私屏」（v1.21，默认 true）：对方控制时可让本机显示器黑屏
; （显示「正在被远程协助，屏幕已隐藏」），对方仍看到真实桌面，并可选屏蔽本机键盘鼠标；
; 断开后自动恢复。需要 Windows 10 2004 及以上；只看不控时不可用
allow_privacy = true
; 本机用户退出隐私屏的快捷键（默认 Ctrl+Alt+Shift+P，至少两个修饰键 + 一个字母 / 数字 / F1-F12），
; 屏蔽本机键鼠时同样有效，黑屏上会显示这个快捷键
privacy_exit_key = Ctrl+Alt+Shift+P

; 能控制本机的对方断开后自动锁屏（v1.21，默认 false）。只看不控、文件传输、
; 本机自己点「断开」或退出程序时不锁
lock_on_disconnect = false
; 对方连接时本机没有显示器（显示器关掉电源或拔掉）就插入虚拟显示器，断开后拔出（v1.23）：auto（默认）/ off
; 需要 Windows 10 1803 及以上的 64 位版本，并开着临时系统服务或系统服务；第一次使用时自动安装开源的 Virtual Display Driver
virtual_display = auto

; 打开程序即可被连接（自动启动被控端，默认 true）
auto_start = true

; 抓屏后端：auto（默认，Win8+ 优先 DXGI 桌面复制，Win7 自动用 GDI）
;           gdi（强制 GDI BitBlt，兼容性最好）
;           dxgi（强制 DXGI，不可用时启动失败并提示原因）
capture = auto

; 画面编码：auto（默认：被控端显卡能编 AV1、控制端能解 AV1 时用 AV1，否则 H.264，再不行 JPEG）
;           h264（只用 H.264） / h265（H.265 需要双方都有 HEVC 编解码器，否则自动用 H.264）
;           av1（同 auto）
;           jpeg（不使用视频编码）
codec = auto
; 显存直编（true / false，默认 false，v1.28）：被控时画面不拷回内存，直接在显卡里转换颜色并编码（NVIDIA / AMD / Intel 硬件编码），
; 省 CPU、帧率更高。需要 DXGI 抓屏；真彩、隐私屏、缩小分辨率时自动用普通方式；出错自动改回普通方式
gpu_encode = false

; 视频画面走 UDP（true / false）。双方都是 v1.14 起、局域网直连或公网 P2P 时，
; H.264/H.265 画面改用 UDP 发送，丢包靠纠错码恢复，不再等重传，卡顿明显减少；
; UDP 不通时自动留在原连接。服务器中转始终走原连接。
udp = true

; 以管理员身份运行（true / false）。被控端是普通权限时，对方打开任务管理器、
; 注册表编辑器等管理员窗口后点击和键盘会被 Windows 拦截；设为 true 启动时
; 自动弹 UAC 提权。锁屏 / UAC 弹窗本身仍需系统服务或临时系统服务。
run_as_admin = false

; 启动时自动开启临时系统服务（true / false，v1.21 起默认 true）。未安装系统服务时，
; 每次启动弹一次 UAC 创建临时服务，以系统权限运行被控端，锁屏 / UAC 界面也能远程
; 查看和操作；ID 和密码不变，程序退出时自动停止并删除。UAC 点「否」时照常以普通
; 权限作为被控端（只是看不到锁屏），不会反复弹窗。已安装系统服务、或开启了
; require_accept（每次连接需本机点击接受）时跳过。
; 也可在「设置 → 系统服务 → 管理…」里勾选 / 取消「每次启动自动开启临时服务」。
temp_service = true

[client]
; 上次连接的对方（ID 或 IP），启动时自动填入
last_peer =
; 输入对方 IP 但没写端口时使用的端口
last_port = 9527
; 连接时同步文本剪贴板
clipboard = true
; 连接时播放对方电脑的声音（对方需 v1.19 起；会话工具栏「声音」可临时开关）
audio = true
; 录屏：会话工具栏「录屏」开始 / 停止。收到的画面原样存成 MP4（不重新编码，几乎不占 CPU），
; 只能录 H.264 / H.265 / AV1 画面（JPEG 画面不能录）
; 连接后自动录屏
record_auto = false
; 录屏包含对方的声音（需要正在播放对方声音）
record_audio = true
; 录屏保存目录，留空 = 程序目录下的 mxpy_rd_recordvideo
record_dir =
; 真彩（true / false）：画面色度不压缩（4:4:4），彩色小字更清楚，码率约高五成到一倍。
; 需要对方 v1.25 起、对方显卡（NVIDIA）或 H.264 软件编码支持；会话工具栏「真彩」可临时开关并记住
true_color = false
; 显卡解码（true / false，默认 false）：控制别人时用显卡（D3D11VA）解码 H.264 / H.265 / AV1，
; 省 CPU。个别显卡驱动可能花屏，打不开或连续出错时自动改用软件解码。下次连接生效
hw_decode = false

; 画面解码：auto / h264 / h265 / av1 / jpeg，含义同 [host] codec
codec = auto
; 视频画面走 UDP（true / false），含义同 [host] udp
udp = true
; 码率上限（Mbps），0 = 自动（按分辨率和画质自动定，网络差时自动下调）。
; 会话工具栏「码率」菜单的选择会写回这里，作为以后连接的默认值
max_mbps = 0

[network]
; 连接方式：auto  = 局域网直连 + 公网（优先 P2P 穿透，失败自动服务器中转），默认
;           lan   = 只用局域网 IP 直连，不连服务器
;           p2p   = 局域网直连 + 公网只用 P2P 穿透
;           relay = 局域网直连 + 公网只用服务器中转
; 公网需要下面的 server 和 token；server 为空时只能局域网直连。
mode = auto
; 公网服务器（mxpy_rd_server）地址：主机:端口，或 tls://主机:端口
server =
; 本机 ID：别人连接本机时填它；留空时自动生成 9 位数字并写回这里
room =
; 对方 ID：上次连接的对方 ID
peer =
; 配对凭据：16～256 个字符，两端一致（明文保存）
token =
; 服务器密钥：服务器（mxpy_rd_server）设了准入密钥时填它，向服务器管理员要（明文保存）
server_key =
; 额外 STUN 服务器，逗号分隔，可留空（中转服务器自带 STUN）
stun =
; P2P 穿透时跳过虚拟网卡（VMware、VirtualBox、Hyper-V/WSL、Docker、ZeroTier、带 VNIC 的 VPN 如 aTrust、代理软件的 TUN 网卡）：yes / no，默认 yes
; 这些网卡往往只通本机虚拟机或特定内网，被选中时画面可能一直黑屏
p2p_skip_virtual = yes
; 虚拟网卡里仍要使用的：网卡名称或描述中的关键字，逗号分隔，例如 ZeroTier、VMnet8
p2p_use_nics =
; 额外跳过的网卡：名称或描述中的关键字，逗号分隔，例如 Tailscale
p2p_skip_nics =
; 发起连接时 P2P 穿透最多等多少秒，不通就改走服务器中转（“仅 P2P”时直接失败）：3～60，默认 12
p2p_timeout = 12

[log]
; 日志在程序目录的 mxpy_rd_logs 里，每天一个文件。启动时自动清理：
; 保留天数，更早的删除；0 = 不按天数删
keep_days = 7
; 日志目录总大小上限（MB），超过时从最旧的删起；0 = 不限
max_mb = 100
`

// iniFile is a minimal INI reader. Keys are stored as "section.key" in lower
// case; values keep their original spelling and may contain '='.
type iniFile struct {
	path   string
	values map[string]string
}

func (f *iniFile) str(section, key string) (string, bool) {
	if f == nil {
		return "", false
	}
	v, ok := f.values[strings.ToLower(section+"."+key)]
	return v, ok
}

func (f *iniFile) boolean(section, key string) (bool, bool) {
	v, ok := f.str(section, key)
	if !ok {
		return false, false
	}
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "1", "true", "yes", "on":
		return true, true
	case "0", "false", "no", "off":
		return false, true
	default:
		return false, false
	}
}

// set writes one key back to the ini file while keeping comments and layout.
// Only keys that already exist in the section are rewritten, which is enough
// for the options the UI exposes.
func (f *iniFile) set(section, key, value string) error {
	if f == nil || f.path == "" {
		return nil
	}
	data, err := os.ReadFile(f.path)
	if err != nil {
		return err
	}

	crlf := strings.Contains(string(data), "\r\n")
	lines := strings.Split(strings.ReplaceAll(string(data), "\r\n", "\n"), "\n")
	wantSection := strings.ToLower(section)
	wantKey := strings.ToLower(key)
	cur := ""
	replaced := false
	inSection := false
	sectionEnd := -1
	for i, line := range lines {
		trim := strings.TrimSpace(line)
		if strings.HasPrefix(trim, "[") && strings.HasSuffix(trim, "]") {
			if inSection {
				sectionEnd = i
				inSection = false
			}
			cur = strings.ToLower(strings.Trim(trim, "[]"))
			if cur == wantSection {
				inSection = true
			}
			continue
		}
		if cur != wantSection || strings.HasPrefix(trim, ";") || strings.HasPrefix(trim, "#") {
			continue
		}
		eq := strings.Index(trim, "=")
		if eq < 0 {
			continue
		}
		if strings.ToLower(strings.TrimSpace(trim[:eq])) != wantKey {
			continue
		}
		indent := line[:len(line)-len(strings.TrimLeft(line, " \t"))]
		lines[i] = indent + key + " = " + value
		replaced = true
		break
	}
	if !replaced {
		// The key is missing (older config file): append it to the section
		// instead of silently dropping the user's choice.
		if inSection && sectionEnd < 0 {
			sectionEnd = len(lines)
		}
		if sectionEnd < 0 {
			if len(lines) > 0 && strings.TrimSpace(lines[len(lines)-1]) != "" {
				lines = append(lines, "")
			}
			lines = append(lines, "["+section+"]", key+" = "+value, "")
		} else {
			// Insert before the blank lines that trail the section so the layout stays
			// readable.
			insertAt := sectionEnd
			for insertAt > 0 && strings.TrimSpace(lines[insertAt-1]) == "" {
				insertAt--
			}
			lines = append(lines[:insertAt], append([]string{key + " = " + value}, lines[insertAt:]...)...)
		}
	}

	out := strings.Join(lines, "\n")
	if crlf {
		out = strings.ReplaceAll(out, "\n", "\r\n")
	}
	if err := os.WriteFile(f.path, []byte(out), 0o644); err != nil {
		return err
	}
	f.values[strings.ToLower(section+"."+key)] = value
	return nil
}

func parseINI(data []byte) map[string]string {
	values := make(map[string]string)
	section := "general"
	text := strings.TrimPrefix(string(data), "\ufeff")
	for _, raw := range strings.Split(text, "\n") {
		line := strings.TrimSpace(strings.TrimSuffix(raw, "\r"))
		if line == "" || strings.HasPrefix(line, "#") || strings.HasPrefix(line, ";") {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			section = strings.ToLower(strings.TrimSpace(line[1 : len(line)-1]))
			continue
		}
		eq := strings.Index(line, "=")
		if eq <= 0 {
			continue
		}
		key := strings.ToLower(strings.TrimSpace(line[:eq]))
		value := strings.TrimSpace(line[eq+1:])
		if len(value) >= 2 {
			if (value[0] == '"' && value[len(value)-1] == '"') || (value[0] == '\'' && value[len(value)-1] == '\'') {
				value = value[1 : len(value)-1]
			}
		}
		if key != "" {
			values[section+"."+key] = value
		}
	}
	return values
}

// loadAppINI finds and parses the editable config file. When no file exists it
// writes a commented template next to the executable (or in the working
// directory if that is not writable).
func loadAppINI(explicit string) *iniFile {
	path, exists := resolveConfigPath(explicit)
	if !exists {
		if err := writeConfigTemplate(path); err == nil {
			exists = true
		}
	}
	f := &iniFile{path: path, values: map[string]string{}}
	if !exists {
		return f
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return f
	}
	if out, changed := migrateConfig(string(data)); changed {
		if err := os.WriteFile(path, []byte(out), 0o644); err == nil {
			data = []byte(out)
		}
	}
	f.values = parseINI(data)
	return f
}

// v1.20 wrote temp_service = false with this comment; v1.21 turns the
// automatic temporary system service on by default.
const tempServiceCommentV120 = "; 启动时自动开启临时系统服务（true / false，v1.20，默认 false）"

// migrateConfig updates a config file written by an older template. A file
// still carrying the v1.20 temp_service comment gets the v1.21 comment and
// temp_service = true (the user asked for every start to ask for the
// temporary system service). It runs once: the comment is replaced.
func migrateConfig(text string) (string, bool) {
	start := strings.Index(text, tempServiceCommentV120)
	if start < 0 {
		return text, false
	}
	keyAt := strings.Index(text[start:], "temp_service")
	if keyAt < 0 {
		return text, false
	}
	keyAt += start
	end := strings.IndexAny(text[keyAt:], "\r\n")
	if end < 0 {
		end = len(text)
	} else {
		end += keyAt
	}
	newBlock := tempServiceBlock()
	if strings.Contains(text, "\r\n") {
		newBlock = strings.ReplaceAll(newBlock, "\n", "\r\n")
	}
	return text[:start] + newBlock + text[end:], true
}

// tempServiceBlock is the temp_service comment and line of the current
// template.
func tempServiceBlock() string {
	t := defaultConfigTemplate
	i := strings.Index(t, "; 启动时自动开启临时系统服务")
	j := strings.Index(t, "temp_service = true")
	if i < 0 || j < 0 {
		return "temp_service = true"
	}
	return t[i : j+len("temp_service = true")]
}

func resolveConfigPath(explicit string) (string, bool) {
	if explicit != "" {
		return explicit, fileExists(explicit)
	}

	var candidates []string
	if exe, err := os.Executable(); err == nil {
		candidates = append(candidates, filepath.Join(filepath.Dir(exe), configFileName))
	}
	if cwd, err := os.Getwd(); err == nil {
		candidates = append(candidates, filepath.Join(cwd, configFileName))
	}
	for _, p := range candidates {
		if fileExists(p) {
			return p, true
		}
	}
	if len(candidates) > 0 {
		return candidates[0], false
	}
	return configFileName, false
}

func fileExists(path string) bool {
	fi, err := os.Stat(path)
	return err == nil && !fi.IsDir()
}

func writeConfigTemplate(path string) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return os.WriteFile(path, []byte("\ufeff"+defaultConfigTemplate), 0o644)
}
