//go:build windows

package ui

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/lxn/walk"
	"golang.org/x/sys/windows"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/service"
)

// refreshServiceStatus shows whether the system service is installed and
// running next to the "管理…" button.
func (a *App) refreshServiceStatus() service.State {
	st := service.Query()
	if a.svcStatus == nil {
		return st
	}
	switch {
	case st.Running:
		a.svcStatus.SetText("运行中（锁屏 / UAC 可远程操作）")
		a.svcStatus.SetTextColor(colorOK)
	case st.Installed:
		a.svcStatus.SetText("已安装，未运行")
		a.svcStatus.SetTextColor(colorErr)
	case a.tempBusy:
		a.svcStatus.SetText("正在开启临时服务…")
		a.svcStatus.SetTextColor(colorIdle)
	case a.tempActive:
		a.svcStatus.SetText("临时服务运行中（退出即删除）")
		a.svcStatus.SetTextColor(colorOK)
	case a.tempNote != "":
		a.svcStatus.SetText("临时服务本次未开启（锁屏 / UAC 不可用）")
		a.svcStatus.SetTextColor(colorErr)
		_ = a.svcStatus.SetToolTipText(a.tempNote)
	default:
		a.svcStatus.SetText("未安装（锁屏 / UAC 需开临时服务）")
		a.svcStatus.SetTextColor(colorIdle)
	}
	return st
}

func (a *App) chooseServiceAction(btn *walk.PushButton) {
	st := a.refreshServiceStatus()
	var items []string
	if !platform.SelfElevated() {
		items = append(items, "以管理员身份重新启动")
	}
	const (
		tempOn   = "开启临时系统服务（本次运行有效，退出即删除）"
		tempOff  = "关闭临时系统服务"
		tempAuto = "每次启动自动开启临时服务"
	)
	checked := -1
	if st.Installed {
		items = append(items, "用当前设置重新安装", "卸载系统服务", "打开日志目录")
	} else {
		if a.tempActive {
			items = append(items, tempOff)
		} else if !a.tempBusy {
			items = append(items, tempOn)
		}
		items = append(items, tempAuto)
		if a.wantsTempService() {
			checked = len(items) - 1
		}
		items = append(items, "安装为系统服务（需要管理员）", "打开日志目录")
	}
	idx := platform.ShowPopupMenu(a.mw.Handle(), btn.Handle(), items, checked)
	if idx < 0 {
		return
	}
	switch items[idx] {
	case tempOn:
		a.startTempService(true)
		a.refreshServiceStatus()
	case tempOff:
		a.stopTempService(true)
	case tempAuto:
		on := !a.wantsTempService()
		if a.fileCfg != nil && a.fileCfg.path != "" {
			if err := a.fileCfg.set("host", "temp_service", strconv.FormatBool(on)); err != nil {
				a.logf("写入配置 [host] temp_service 失败：%v", err)
				return
			}
		}
		if on {
			a.logf("已设置每次启动自动开启临时系统服务（启动时会弹一次 UAC）")
		} else {
			a.logf("已取消每次启动自动开启临时系统服务")
		}
	case "安装为系统服务（需要管理员）", "用当前设置重新安装":
		a.installServiceFromUI()
	case "以管理员身份重新启动":
		a.restartElevated()
	case "卸载系统服务":
		a.uninstallServiceFromUI()
	case "打开日志目录":
		if dir, err := logDir(); err == nil {
			_ = openPath(dir)
		}
	}
}

// installServiceFromUI writes the current host settings to the config file
// (the service has no window, so the password must be fixed) and starts the
// elevated installer.
func (a *App) installServiceFromUI() {
	pwd := a.hostPwd
	if len(pwd) < 6 {
		a.setHostStatus("访问密码至少 6 位", colorErr)
		return
	}
	port := strings.TrimSpace(a.hostPort)
	if n, err := strconv.Atoi(port); err != nil || n < 1 || n > 65535 {
		a.setHostStatus("端口无效", colorErr)
		return
	}
	if a.fileCfg == nil || a.fileCfg.path == "" {
		a.logf("找不到配置文件，无法安装系统服务")
		return
	}
	if a.publicEnabled() {
		if _, err := a.transportConfig(); err != nil {
			a.setHostStatus(err.Error(), colorErr)
			return
		}
	}

	msg := "安装后，本机开机即以系统权限运行被控端（不需要登录），锁屏、UAC 和登录界面也能远程查看和操作。\n\n" +
		"将使用当前的端口/公网设置（本机 ID），并把访问密码固定为当前密码，以明文写入配置文件：\n" + a.fileCfg.path +
		"\n\n系统服务权限很高，请使用足够强的密码。继续吗？"
	if a.msgBox("main", "安装系统服务", msg, walk.MsgBoxYesNo|walk.MsgBoxIconWarning) != walk.DlgCmdYes {
		return
	}

	if a.tempActive {
		a.logf("先关闭临时系统服务，改为安装正式系统服务")
		a.stopTempService(false)
	}
	if a.hostRunning {
		a.logf("先停止界面里的被控端，避免与系统服务占用同一端口/ID")
		a.stopHost()
	}

	set := func(key, value string) {
		if err := a.fileCfg.set("host", key, value); err != nil {
			a.logf("写入配置 [host] %s 失败：%v", key, err)
		}
	}
	set("auto_password", "false")
	set("password", pwd)
	set("port", port)
	set("allow_control", strconv.FormatBool(a.allowControl))
	set("allow_clipboard", strconv.FormatBool(a.allowClip))
	set("allow_audio", strconv.FormatBool(a.allowAudio))
	set("mute_local", strconv.FormatBool(a.muteLocal))
	a.saveNetwork()
	a.fixedPwd = true
	a.autoPwd = false
	a.refreshHostView()

	exe, err := os.Executable()
	if err != nil {
		a.logf("安装失败：%v", err)
		return
	}
	cfgPath, _ := filepath.Abs(a.fileCfg.path)
	args := "-install-service -config " + syscall.EscapeArg(cfgPath)
	if err := service.RunElevated(exe, args); err != nil {
		a.logf("未获得管理员权限，取消安装：%v", err)
		return
	}
	a.logf("正在安装系统服务…")
	a.waitService(func(st service.State) bool { return st.Running }, "系统服务已安装并运行", "系统服务未能启动，请查看安装提示或 mxpy_rd_logs 中的 service/agent 日志")
}

func (a *App) uninstallServiceFromUI() {
	if a.msgBox("main", "卸载系统服务", "卸载后锁屏、UAC 界面将无法远程操作。继续吗？", walk.MsgBoxYesNo|walk.MsgBoxIconQuestion) != walk.DlgCmdYes {
		return
	}
	exe, err := os.Executable()
	if err != nil {
		a.logf("卸载失败：%v", err)
		return
	}
	if err := service.RunElevated(exe, "-uninstall-service"); err != nil {
		a.logf("未获得管理员权限，取消卸载：%v", err)
		return
	}
	a.logf("正在卸载系统服务…")
	a.waitService(func(st service.State) bool { return !st.Installed }, "系统服务已卸载", "系统服务仍然存在，请查看卸载提示")
}

// waitService polls the service state after the elevated helper was started.
func (a *App) waitService(done func(service.State) bool, okText, failText string) {
	go func() {
		deadline := time.Now().Add(30 * time.Second)
		for time.Now().Before(deadline) {
			time.Sleep(time.Second)
			if done(service.Query()) {
				a.mw.Synchronize(func() {
					a.refreshServiceStatus()
					a.refreshHostView()
					a.logf("%s", okText)
				})
				return
			}
		}
		a.mw.Synchronize(func() {
			a.refreshServiceStatus()
			a.logf("%s", failText)
		})
	}()
}

func openPath(path string) error {
	verb, _ := windows.UTF16PtrFromString("open")
	p, _ := windows.UTF16PtrFromString(path)
	return windows.ShellExecute(0, verb, p, nil, nil, windows.SW_SHOWNORMAL)
}
