//go:build windows

package main

import (
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/lxn/walk"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/platform/crashguard"
	"mxpyrd/internal/platform/ffcodec"
	"mxpyrd/internal/platform/mfcodec"
	"mxpyrd/internal/service"
	"mxpyrd/internal/ui"
	"mxpyrd/internal/wailsui"
)

// version is injected at build time with -ldflags "-X main.version=1.0.0".
var version = "dev"

func main() {
	// A panic in a GUI process would otherwise vanish without a trace, since
	// the console is not attached. Keep a crash log for support.
	defer func() {
		if r := recover(); r != nil {
			reportPanic(r)
		}
	}()
	// Panics on other goroutines, Go runtime fatal errors and native
	// exceptions (C code, Media Foundation / driver threads) go to a
	// crash_<time>.log next to the normal logs; it is removed on a clean exit.
	prevCrashes := crashguard.Install(crashDir())
	defer crashguard.Close()
	crashguard.Test()

	port := flag.String("port", "", "被控端监听端口（默认读取 mxpy_rd_config.ini，未配置则为 9527）")
	password := flag.String("password", "", "被控端访问密码，至少 6 位")
	autoHost := flag.Bool("host", false, "启动后自动开启被控端服务")
	peer := flag.String("peer", "", "控制端默认填写的对方 IP")
	configPath := flag.String("config", "", "配置文件路径（默认查找 exe 目录或当前目录的 mxpy_rd_config.ini）")
	capture := flag.String("capture", "", "抓屏后端：auto（默认，Win8+ 优先 DXGI）/ gdi / dxgi")
	network := flag.String("network", "", "连接方式：lan（默认）/ auto（公网 P2P 优先，失败中转）/ p2p / relay")
	server := flag.String("server", "", "公网中转服务器，主机:端口 或 tls://主机:端口")
	room := flag.String("room", "", "公网本机 ID（被控端）")
	token := flag.String("token", "", "公网配对凭据，16～256 个字符（两端一致）")
	stunServers := flag.String("stun", "", "额外 STUN 服务器，逗号分隔（可选）")
	codec := flag.String("codec", "", "画面编码：auto（默认）/ h264 / h265 / jpeg，同时作用于被控端和控制端")
	codecSelfTest := flag.Bool("codec-selftest", false, "运行 H.264/H.265 编解码自检，结果写入 exe 同目录的 mxpyrd_codec_selftest.txt")
	installSvc := flag.Bool("install-service", false, "安装并启动系统服务（需要管理员，配置文件须为固定密码）")
	uninstallSvc := flag.Bool("uninstall-service", false, "停止并卸载系统服务（需要管理员）")
	uninstallVD := flag.Bool("uninstall-vdisplay", false, "删除虚拟显示器设备（v1.23，需要管理员）")
	runService := flag.Bool("service", false, "由 Windows 服务管理器调用，不要手动使用")
	runAgent := flag.Bool("agent", false, "由系统服务在用户会话中启动的被控端，不要手动使用")
	waitPid := flag.Int("wait-pid", 0, "先等待该进程退出（以管理员身份重新启动时内部使用）")
	// Temporary system service (v1.20), internal use only.
	tempStart := flag.Bool("temp-service-start", false, "内部使用：提权后创建并启动临时系统服务")
	tempService := flag.Bool("temp-service", false, "内部使用：由 Windows 服务管理器启动的临时系统服务")
	ownerPid := flag.Uint("owner-pid", 0, "内部使用：临时系统服务所属的程序进程")
	ownerSid := flag.String("owner-sid", "", "内部使用：可停止临时系统服务的用户")
	settingsPath := flag.String("settings", "", "内部使用：临时系统服务设置文件")
	resultPath := flag.String("result", "", "内部使用：临时系统服务创建结果文件")
	settingsStdin := flag.Bool("settings-stdin", false, "内部使用：被控端设置从标准输入读取（临时系统服务）")
	watchPid := flag.String("watch-pid", "", "内部使用：这些进程退出时被控端随之退出")
	flag.Parse()

	internal := *uninstallVD || *runService || *runAgent || *installSvc || *uninstallSvc || *codecSelfTest || *tempStart || *tempService

	if *waitPid > 0 {
		platform.WaitProcessExit(*waitPid, 10*time.Second)
	} else if !internal && !platform.SelfElevated() && ui.WantsAdmin(*configPath) {
		// [host] run_as_admin = true: come back through UAC. If the user
		// declines, keep running with normal rights.
		if ui.RelaunchElevated(false) == nil {
			return
		}
	}

	switch {
	case *codecSelfTest:
		runCodecSelfTest()
		return
	case *runService:
		if !service.IsService() {
			walk.MsgBox(nil, "系统服务", "-service 只能由 Windows 服务管理器启动，请使用 -install-service 安装。", walk.MsgBoxIconError)
			return
		}
		cfg := *configPath
		if cfg != "" {
			if abs, err := filepath.Abs(cfg); err == nil {
				cfg = abs
			}
		}
		_ = service.Run(cfg)
		return
	case *tempService:
		// No IsService check: svc.Run fails by itself outside the service
		// manager (and wine's services do not pass svc.IsWindowsService).
		_ = service.RunTemp(*settingsPath, uint32(*ownerPid))
		return
	case *tempStart:
		os.Exit(ui.TempServiceHelper(*settingsPath, *resultPath, uint32(*ownerPid), *ownerSid))
	case *runAgent:
		// Without DPI awareness GDI sees a scaled desktop and captures only
		// part of a high-DPI screen.
		platform.EnableDPIAwareness()
		var watch []uint32
		for _, f := range strings.Split(*watchPid, ",") {
			if n, err := strconv.ParseUint(strings.TrimSpace(f), 10, 32); err == nil && n > 0 {
				watch = append(watch, uint32(n))
			}
		}
		_ = ui.RunAgent(ui.Options{Version: version, ConfigPath: *configPath, SettingsStdin: *settingsStdin, WatchPIDs: watch})
		return
	case *uninstallVD:
		if err := platform.UninstallVirtualDisplay(); err != nil {
			fmt.Fprintln(os.Stderr, "删除虚拟显示器失败：", err)
			os.Exit(1)
		}
		fmt.Println("虚拟显示器已删除")
		return
	case *installSvc, *uninstallSvc:
		manageService(*installSvc, *configPath)
		return
	}

	// walk creates windows on the calling OS thread, which therefore must not
	// be migrated by the Go scheduler.
	runtime.LockOSThread()
	platform.EnableDPIAwareness()

	walk.App().SetOrganizationName("mxpyrd")
	walk.App().SetProductName("墨雪飘影远程")

	opts := ui.Options{
		Version:     version,
		AutoHost:    *autoHost,
		Port:        *port,
		Password:    *password,
		PeerIP:      *peer,
		ConfigPath:  *configPath,
		Capture:     *capture,
		Codec:       *codec,
		Network:     *network,
		Server:      *server,
		Room:        *room,
		Token:       *token,
		STUN:        *stunServers,
		PrevCrashes: prevCrashes,
	}

	// v2.0: walk (sessions, file transfer, log, host panel…) runs on its
	// own OS thread with the old main window hidden; Wails owns the main
	// thread and draws the main window, settings and tray.
	ui.Headless = true
	type started struct {
		app *ui.App
		err error
	}
	ch := make(chan started, 1)
	done := make(chan struct{})
	go func() {
		runtime.LockOSThread()
		defer close(done)
		app, err := ui.New(opts)
		ch <- started{app, err}
		if err == nil {
			app.Run()
		}
	}()
	st := <-ch
	if st.err != nil {
		walk.MsgBox(nil, "启动失败", st.err.Error(), walk.MsgBoxIconError)
		return
	}
	if !wailsui.Available() {
		// No WebView2 runtime: the classic window, everything still works.
		st.app.UIShowClassic()
	} else if err := wailsui.Run(st.app, done); err != nil {
		// No WebView2 (or it failed): fall back to the classic window.
		st.app.UIShowClassic()
	}
	<-done
}

// manageService handles -install-service / -uninstall-service. Without
// administrator rights it re-runs itself through the UAC prompt.
func manageService(install bool, configPath string) {
	title := "安装系统服务"
	if !install {
		title = "卸载系统服务"
	}
	if !service.IsAdmin() {
		exe, err := os.Executable()
		if err == nil {
			args := "-uninstall-service"
			if install {
				args = "-install-service"
				if configPath != "" {
					if abs, aerr := filepath.Abs(configPath); aerr == nil {
						configPath = abs
					}
					args += " -config " + syscall.EscapeArg(configPath)
				}
			}
			err = service.RunElevated(exe, args)
		}
		if err != nil {
			walk.MsgBox(nil, title, "需要管理员权限："+err.Error(), walk.MsgBoxIconError)
		}
		return
	}

	if !install {
		if err := service.Uninstall(); err != nil {
			walk.MsgBox(nil, title, "卸载失败："+err.Error(), walk.MsgBoxIconError)
			return
		}
		walk.MsgBox(nil, title, "系统服务已停止并卸载。", walk.MsgBoxIconInformation)
		return
	}

	path, err := ui.InstallService(configPath)
	if err != nil {
		walk.MsgBox(nil, title, "安装失败："+err.Error(), walk.MsgBoxIconError)
		return
	}
	exe, _ := os.Executable()
	walk.MsgBox(nil, title, fmt.Sprintf("系统服务已安装并启动，开机自动运行。\n锁屏、UAC 和登录界面现在可以远程查看和操作，控制端可发送 Ctrl+Alt+Del。\n\n配置文件：%s\n日志目录：%s\n\n请不要移动或删除这个程序文件，否则服务将无法启动。",
		path, filepath.Join(filepath.Dir(exe), "mxpy_rd_logs")), walk.MsgBoxIconInformation)
}

// runCodecSelfTest runs the hidden --codec-selftest mode: it checks Media
// Foundation, encodes and decodes a synthetic clip and shows the report. The
// exe is a GUI subsystem program, so the report goes to a text file next to
// it (or the working / temp directory) and to a message box.
func runCodecSelfTest() {
	report := mfcodec.SelfTest()
	if ffcodec.Built {
		report += "\n" + ffcodec.SelfTest()
	}
	text := strings.ReplaceAll(report, "\n", "\r\n")
	var dirs []string
	if exe, err := os.Executable(); err == nil {
		dirs = append(dirs, filepath.Dir(exe))
	}
	if wd, err := os.Getwd(); err == nil {
		dirs = append(dirs, wd)
	}
	dirs = append(dirs, os.TempDir())
	saved := ""
	for _, d := range dirs {
		p := filepath.Join(d, "mxpyrd_codec_selftest.txt")
		if os.WriteFile(p, []byte("\ufeff"+text), 0o644) == nil {
			saved = p
			break
		}
	}
	if saved != "" {
		report += "\n报告已保存到：" + saved
	} else {
		report += "\n（报告文件写入失败）"
	}
	walk.MsgBox(nil, "H.264/H.265 编解码自检", report, walk.MsgBoxIconInformation)
}

func crashDir() string {
	dir := ""
	if wd, err := os.Getwd(); err == nil {
		d := filepath.Join(wd, "mxpy_rd_logs")
		if os.MkdirAll(d, 0o755) == nil {
			dir = d
		}
	}
	if dir == "" {
		base := os.Getenv("LOCALAPPDATA")
		if base == "" {
			base = os.TempDir()
		}
		dir = filepath.Join(base, "mxpy_rd", "mxpy_rd_logs")
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return ""
		}
	}
	return dir
}

func reportPanic(r interface{}) {
	dir := crashDir()
	if dir == "" {
		return
	}
	name := "crash_" + time.Now().Format("20060102_150405") + ".log"
	f, err := os.OpenFile(filepath.Join(dir, name), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return
	}
	defer f.Close()
	_, _ = fmt.Fprintf(f, "%s panic: %v\n%s\n", time.Now().Format("2006-01-02 15:04:05"), r, debug.Stack())
}
