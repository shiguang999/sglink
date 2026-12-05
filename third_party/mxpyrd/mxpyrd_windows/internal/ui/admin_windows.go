//go:build windows

package ui

import (
	"fmt"
	"os"
	"strconv"
	"strings"
	"syscall"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/service"
)

// inputBlockedNotice explains to the viewer why its clicks stopped working
// when the host's foreground window runs as administrator and this program
// does not.
func inputBlockedNotice() string {
	blocked, name := platform.ForegroundBlocksInput()
	if !blocked {
		return ""
	}
	if name == "" {
		name = "当前窗口"
	}
	return fmt.Sprintf("对方前台窗口 %s 以管理员权限运行，被控端是普通权限，点击和键盘被 Windows 拦截（鼠标移动仍有效）。"+
		"请在被控端用「以管理员身份重新启动」、开启临时系统服务或安装系统服务；或请对方在本机切换到其他窗口。", name)
}

// WantsAdmin reports whether the config file asks the program to run as
// administrator ([host] run_as_admin = true).
func WantsAdmin(configPath string) bool {
	f := loadAppINI(configPath)
	if f == nil {
		return false
	}
	v, ok := f.boolean("host", "run_as_admin")
	return ok && v
}

// RelaunchElevated restarts this program through the UAC prompt with the same
// command line (without -host when dropHost is set) plus extra, and -wait-pid so the new copy waits for this one to
// exit (and free the listening port). It returns once the elevated copy has
// started; the caller then exits.
func RelaunchElevated(dropHost bool, extra ...string) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	var args []string
	skip := false
	for _, s := range os.Args[1:] {
		if skip {
			skip = false
			continue
		}
		switch strings.TrimLeft(s, "-") {
		case "wait-pid":
			skip = true
			continue
		case "host":
			if dropHost {
				continue
			}
		}
		if strings.HasPrefix(strings.TrimLeft(s, "-"), "wait-pid=") {
			continue
		}
		args = append(args, syscall.EscapeArg(s))
	}
	args = append(args, extra...)
	args = append(args, "-wait-pid", strconv.Itoa(os.Getpid()))
	return service.RunElevated(exe, strings.Join(args, " "))
}

// restartElevated is the "以管理员身份重新启动" menu item.
func (a *App) restartElevated() {
	var extra []string
	if a.hostRunning {
		extra = append(extra, "-host")
	}
	if err := RelaunchElevated(true, extra...); err != nil {
		a.logf("未获得管理员权限，继续以普通权限运行：%v", err)
		return
	}
	a.logf("已启动管理员权限的新实例，本窗口退出")
	a.mw.Close()
}

// logElevationHint tells the user, when the host starts without
// administrator rights, what that means for administrator windows.
func (a *App) logElevationHint() {
	if platform.SelfElevated() {
		a.logf("权限：管理员（可操作任务管理器等管理员窗口）")
		return
	}
	a.logf("权限：普通用户。对方打开任务管理器等管理员窗口时将无法点击和输入；需要时点「系统服务 → 管理… → 以管理员身份重新启动」，或在配置文件 [host] 中设置 run_as_admin = true")
}
