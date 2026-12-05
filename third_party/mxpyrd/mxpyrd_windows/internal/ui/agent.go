//go:build windows

package ui

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/platform"
	"mxpyrd/internal/platform/sound"
	"mxpyrd/internal/service"
	"mxpyrd/internal/session"
	"mxpyrd/internal/transport"
)

// serviceSettings is what the headless agent needs from mxpy_rd_config.ini.
type serviceSettings struct {
	configPath     string
	password       string
	port           string
	allowControl   bool
	allowClipboard bool
	allowAudio     bool
	muteLocal      bool
	allowPrivacy   bool
	lockOnDisc     bool
	privacyExitKey string
	virtualDisplay string
	capture        platform.CaptureBackend
	codec          string
	gpuEncode      bool // [host] gpu_encode (v1.28)
	noUDP          bool
	public         bool
	net            transport.Config
	// panelPipe and ownerSID (temporary service only): where to tell the
	// window about connections, and who may listen (agentpipe.go).
	panelPipe string
	ownerSID  string
}

// CheckServiceConfig validates the config file for service mode and returns
// its absolute path. The agent has no window to show a random password, so a
// fixed password is required.
func CheckServiceConfig(explicit string) (string, error) {
	s, err := readServiceSettings(explicit)
	if err != nil {
		return "", err
	}
	return s.configPath, nil
}

func readServiceSettings(explicit string) (serviceSettings, error) {
	f := loadAppINI(explicit)
	path, err := filepath.Abs(f.path)
	if err != nil {
		path = f.path
	}
	s := serviceSettings{configPath: path, allowControl: true, allowClipboard: true, allowAudio: true, allowPrivacy: true, port: "9527"}
	if !fileExists(path) {
		return s, fmt.Errorf("找不到配置文件 %s", path)
	}

	auto := true
	if v, ok := f.boolean("host", "auto_password"); ok {
		auto = v
	}
	pwd, _ := f.str("host", "password")
	pwd = strings.TrimSpace(pwd)
	if auto || len(pwd) < 6 {
		return s, fmt.Errorf("系统服务需要固定密码：请在 %s 的 [host] 中设置 auto_password = false 和至少 6 位的 password", path)
	}
	s.password = pwd

	if v, ok := f.str("host", "port"); ok && strings.TrimSpace(v) != "" {
		s.port = strings.TrimSpace(v)
	}
	if n, err := strconv.Atoi(s.port); err != nil || n < 1 || n > 65535 {
		return s, fmt.Errorf("端口无效：%s", s.port)
	}
	if v, ok := f.boolean("host", "allow_control"); ok {
		s.allowControl = v
	}
	if v, ok := f.boolean("host", "allow_clipboard"); ok {
		s.allowClipboard = v
	}
	if v, ok := f.boolean("host", "allow_audio"); ok {
		s.allowAudio = v
	}
	if v, ok := f.boolean("host", "mute_local"); ok {
		s.muteLocal = v
	}
	if v, ok := f.boolean("host", "allow_privacy"); ok {
		s.allowPrivacy = v
	}
	if v, ok := f.boolean("host", "lock_on_disconnect"); ok {
		s.lockOnDisc = v
	}
	if v, ok := f.str("host", "virtual_display"); ok {
		s.virtualDisplay = v
	}
	if v, ok := f.str("host", "privacy_exit_key"); ok {
		s.privacyExitKey = strings.TrimSpace(v)
	}
	capture, _ := f.str("host", "capture")
	s.capture = parseCaptureBackend(capture)
	s.codec = "auto"
	if v, ok := f.str("host", "codec"); ok && strings.TrimSpace(v) != "" {
		s.codec = strings.TrimSpace(v)
	}
	if v, ok := f.boolean("host", "gpu_encode"); ok {
		s.gpuEncode = v
	}
	if v, ok := f.boolean("host", "udp"); ok {
		s.noUDP = !v
	}

	str := func(key string) string {
		v, _ := f.str("network", key)
		return strings.TrimSpace(v)
	}
	mode, err := transport.ParseMode(str("mode"))
	if err != nil {
		return s, err
	}
	if mode.Public() && str("server") != "" {
		s.public = true
		room := str("room")
		if room == "" {
			room = hostnet.NewID()
			_ = f.set("network", "room", room)
		}
		s.net = transport.Config{Mode: mode, Server: str("server"), Room: room, Token: str("token"), AccessKey: str("server_key")}
		s.net.DeviceKey = deviceKey(f, func(string, ...interface{}) {})
		s.net.OnID = func(id string) { _ = f.set("network", "room", id) }
		for _, v := range strings.FieldsFunc(str("stun"), func(r rune) bool { return r == ',' || r == ';' || r == ' ' }) {
			s.net.STUN = append(s.net.STUN, v)
		}
		readNICSettings(str).apply(&s.net)
		if err := s.net.Validate(); err != nil {
			return s, err
		}
	}
	return s, nil
}

// tempSettings is what the window hands the temporary system service (v1.20)
// and the service hands each agent on its standard input: the window's own
// host settings, so the agent answers with the same password, port and ID.
type tempSettings struct {
	Version        int    `json:"v"`
	Password       string `json:"password"`
	Port           string `json:"port"`
	AllowControl   bool   `json:"allow_control"`
	AllowClipboard bool   `json:"allow_clipboard"`
	AllowAudio     bool   `json:"allow_audio"`
	MuteLocal      bool   `json:"mute_local"`
	// AllowPrivacy (v1.21); nil means allowed.
	AllowPrivacy *bool `json:"allow_privacy,omitempty"`
	// LockOnDisc and PrivacyExitKey (v1.21).
	LockOnDisc     bool   `json:"lock_on_disconnect,omitempty"`
	PrivacyExitKey string `json:"privacy_exit_key,omitempty"`
	// VirtualDisplay (v1.23): [host] virtual_display, "" = auto.
	VirtualDisplay string           `json:"virtual_display,omitempty"`
	Capture        string           `json:"capture"`
	Codec          string           `json:"codec"`
	GPUEncode      bool             `json:"gpu_encode,omitempty"`
	NoUDP          bool             `json:"no_udp"`
	Public         bool             `json:"public"`
	Net            transport.Config `json:"net"`
	// PanelPipe and OwnerSID (v1.22.2): the window's connection panel pipe.
	PanelPipe string `json:"panel_pipe,omitempty"`
	OwnerSID  string `json:"owner_sid,omitempty"`
}

func (t tempSettings) serviceSettings() (serviceSettings, error) {
	s := serviceSettings{
		configPath:     "（临时系统服务，设置来自程序窗口）",
		password:       t.Password,
		port:           t.Port,
		allowControl:   t.AllowControl,
		allowClipboard: t.AllowClipboard,
		allowAudio:     t.AllowAudio,
		muteLocal:      t.MuteLocal,
		allowPrivacy:   t.AllowPrivacy == nil || *t.AllowPrivacy,
		lockOnDisc:     t.LockOnDisc,
		privacyExitKey: t.PrivacyExitKey,
		virtualDisplay: t.VirtualDisplay,
		capture:        parseCaptureBackend(t.Capture),
		codec:          t.Codec,
		gpuEncode:      t.GPUEncode,
		noUDP:          t.NoUDP,
		public:         t.Public,
		net:            t.Net,
		panelPipe:      t.PanelPipe,
		ownerSID:       t.OwnerSID,
	}
	if len(s.password) < 6 {
		return s, errors.New("访问密码少于 6 位")
	}
	if n, err := strconv.Atoi(s.port); err != nil || n < 1 || n > 65535 {
		return s, fmt.Errorf("端口无效：%s", s.port)
	}
	if s.codec == "" {
		s.codec = "auto"
	}
	if s.public {
		if err := s.net.Validate(); err != nil {
			return s, err
		}
	}
	return s, nil
}

// readTempSettings reads the settings the temporary service writes to the
// agent's standard input.
func readTempSettings(r io.Reader) (serviceSettings, error) {
	data, err := io.ReadAll(io.LimitReader(r, 64<<10))
	if err != nil {
		return serviceSettings{}, fmt.Errorf("读取临时服务设置失败：%w", err)
	}
	var t tempSettings
	if err := json.Unmarshal(data, &t); err != nil {
		return serviceSettings{}, fmt.Errorf("临时服务设置格式错误：%w", err)
	}
	return t.serviceSettings()
}

// RunAgent is the host started by the system service inside the console
// session (as SYSTEM). It has no window: settings come from the config file
// and everything is written to mxpy_rd_logs\agent_*.log. It returns only on a
// fatal error; the service restarts it.
func RunAgent(opts Options) error {
	if exe, err := os.Executable(); err == nil {
		_ = os.Chdir(filepath.Dir(exe))
	}
	logf, closeLog := openAgentLog()
	defer closeLog()
	var s serviceSettings
	var err error
	if opts.SettingsStdin {
		logf("临时系统服务被控端 v%s 启动（PID %d），程序退出时自动结束", opts.Version, os.Getpid())
		// Follow the temporary service and the window: never outlive them.
		service.WatchProcesses(opts.WatchPIDs, func(pid uint32) {
			logf("进程 %d 已退出，临时系统服务被控端结束", pid)
			closeLog()
			os.Exit(0)
		})
		s, err = readTempSettings(os.Stdin)
		if err != nil {
			logf("%v", err)
			return err
		}
		logf("设置来自程序窗口：端口 %s，公网 %v", s.port, s.public)
	} else {
		logf("系统服务被控端 v%s 启动（PID %d）", opts.Version, os.Getpid())
		s, err = readServiceSettings(opts.ConfigPath)
		if err != nil {
			logf("配置错误：%v", err)
			return err
		}
		logf("配置文件：%s", s.configPath)
	}

	platform.EnableDesktopFollow()
	platform.SetVirtualDisplayMode(s.virtualDisplay)
	platform.SetGPUEncode(s.gpuEncode)
	platform.CleanupVirtualDisplay(logf)
	capturer, err := platform.NewCaptureSource(s.capture)
	if err != nil {
		logf("初始化抓屏失败：%v", err)
		return err
	}
	defer capturer.Close()
	logf("采集后端：%s", capturer.BackendName())
	capturer.SetPathCallback(func(p string) { logf("实际采集路径：%s", p) })
	capturer.SetDesktopCallback(func(name string) { logf("输入桌面切换：%s", name) })
	sink := platform.NewInputSink()
	defer sink.Close()

	var clip session.Clipboard
	if s.allowClipboard {
		clip = platform.NewClipboard()
	}
	pipe := startAgentPipe(s.panelPipe, s.ownerSID, logf)
	host := session.NewHost(capturer, sink, session.HostOptions{
		Password:       s.password,
		AllowControl:   s.allowControl,
		AllowClipboard: s.allowClipboard,
		Clipboard:      clip,
		Logf:           logf,
		OnSAS:          service.RequestSAS,
		Video:          platform.SystemVideoCodecs(),
		Codec:          s.codec,
		NoUDP:          s.noUDP,
		// Sound is captured here, in the agent that also captures the
		// screen (SYSTEM in the console session), like Sunshine.
		Audio:      sound.Backend(),
		AllowAudio: s.allowAudio,
		MuteLocal:  s.muteLocal,
		// The privacy screen's windows live in this agent too: SYSTEM in
		// the console session, following the input desktop.
		Privacy:      agentPrivacy(s, logf),
		AllowPrivacy: s.allowPrivacy,
		// LockWorkStation on the input desktop, falling back to
		// disconnecting the console session (platform/lock_windows.go).
		LockScreen:       platform.LockScreen,
		LockOnDisconnect: s.lockOnDisc,
		OnClient: func(addr string, connected bool) {
			if connected {
				logf("控制端已连接：%s", describeRemote(addr))
			} else {
				logf("控制端已断开：%s", describeRemote(addr))
			}
		},
		OnViewer:  pipe.onViewer,
		OnPrivacy: pipe.onPrivacy,
	})
	pipe.run(host)

	// Serve the LAN port and, when configured, the public server at the
	// same time, like the window does.
	merged := hostnet.NewMerged()
	if ln, err := net.Listen("tcp", ":"+s.port); err == nil {
		merged.Add(ln)
		logf("被控端已启动，局域网端口 %s", s.port)
	} else {
		logf("监听端口 %s 失败：%v", s.port, err)
		if !s.public {
			return err
		}
	}
	if err := host.Serve(merged); err != nil {
		logf("启动被控端失败：%v", err)
		return err
	}
	if !s.public {
		select {}
	}

	// The coordination server may be unreachable right after boot: keep
	// trying instead of letting the service restart us in a tight loop.
	delay := time.Second
	for {
		ln, err := transport.Listen(s.net, logf)
		if err == nil {
			merged.Add(ln)
			logf("被控端已上线：%s，ID %s（%s）", s.net.Server, s.net.Room, s.net.Mode.Label())
			select {}
		}
		logf("上线失败：%v，%s 后重试", err, delay)
		time.Sleep(delay)
		if delay < 30*time.Second {
			delay *= 2
		}
	}
}

func openAgentLog() (func(string, ...interface{}), func()) {
	var mu sync.Mutex
	var f *os.File
	pid := os.Getpid()
	if dir, err := logDir(); err == nil {
		// v1.25: agent_<yyyymmdd>.log shared by every agent of the day,
		// each line tagged with its process id.
		if lf, path, err := openDailyLog(dir, "agent"); err == nil {
			f = lf
			go func() {
				keep, maxMB := logLimits("")
				cleanLogs(dir, keep, maxMB, path)
			}()
		}
	}
	logf := func(format string, args ...interface{}) {
		if f == nil {
			return
		}
		mu.Lock()
		defer mu.Unlock()
		fmt.Fprintf(f, "%s  [%d] %s\r\n", time.Now().Format("2006-01-02 15:04:05"), pid, fmt.Sprintf(format, args...))
	}
	return logf, func() {
		if f != nil {
			f.Close()
		}
	}
}

var errNotAdmin = errors.New("需要管理员权限")

// InstallService registers the service for this exe and config. Called in the
// elevated process started for -install-service.
func InstallService(explicitConfig string) (string, error) {
	if !service.IsAdmin() {
		return "", errNotAdmin
	}
	path, err := CheckServiceConfig(explicitConfig)
	if err != nil {
		return "", err
	}
	exe, err := os.Executable()
	if err != nil {
		return "", err
	}
	if exe, err = filepath.Abs(exe); err != nil {
		return "", err
	}
	return path, service.Install(exe, path)
}

// agentPrivacy is the agent's privacy screen with the configured exit key.
func agentPrivacy(s serviceSettings, logf func(string, ...interface{})) *platform.PrivacyScreen {
	p := platform.NewPrivacyScreen(logf)
	if s.privacyExitKey != "" {
		if err := p.SetExitKey(s.privacyExitKey); err != nil {
			logf("[host] privacy_exit_key 无效（%v），使用默认 %s", err, platform.DefaultPrivacyExitKey)
		}
	}
	return p
}
