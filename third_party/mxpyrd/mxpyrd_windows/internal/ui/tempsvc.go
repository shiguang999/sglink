//go:build windows

package ui

import (
	"encoding/json"
	"errors"
	"fmt"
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

// Temporary system service (v1.20): see internal/service/temp_windows.go.
// The window builds the settings of its own host (same password, port and
// ID), stops its host and has the elevated helper start the service; the
// service's SYSTEM agent then serves viewers and can show the lock screen
// and UAC. When the temporary service stops (the user turns it off, it dies)
// the window's own host comes back. On exit the window stops it; the service
// also stops by itself when the window process is gone.

// Exit codes of the -temp-service-start helper.
const (
	tempHelperOK     = 0
	tempHelperFailed = 2
)

// tempHelperTimeout bounds the wait for the elevated helper (UAC prompt
// included).
const tempHelperTimeout = 3 * time.Minute

// TempServiceHelper runs in the elevated process started for
// -temp-service-start: it reads the request the window left in its own
// profile, deletes it at once, creates and starts the temporary service and
// writes the outcome for the window.
func TempServiceHelper(reqPath, resultPath string, ownerPID uint32, ownerSID string) int {
	fail := func(msg string) int {
		if resultPath != "" {
			_ = os.WriteFile(resultPath, []byte(msg), 0o600)
		}
		return tempHelperFailed
	}
	data, err := os.ReadFile(reqPath)
	_ = os.Remove(reqPath)
	if err != nil || len(data) == 0 {
		return fail("读取临时服务请求失败")
	}
	var t tempSettings
	if err := json.Unmarshal(data, &t); err != nil {
		return fail("临时服务请求格式错误")
	}
	if _, err := t.serviceSettings(); err != nil {
		return fail(err.Error())
	}
	exe, err := os.Executable()
	if err != nil {
		return fail(err.Error())
	}
	if err := service.StartTemp(exe, data, ownerPID, ownerSID); err != nil {
		return fail(err.Error())
	}
	if resultPath != "" {
		_ = os.WriteFile(resultPath, []byte("ok"), 0o600)
	}
	return tempHelperOK
}

// tempServiceOn reports whether a temporary service hosts this computer
// (ours or another instance's).
func (a *App) tempServiceOn() bool {
	if a.tempActive {
		return true
	}
	return service.QueryTemp().Running
}

// buildTempSettings collects the window's host settings for the agent.
func (a *App) buildTempSettings() (tempSettings, error) {
	t := tempSettings{
		Version:        1,
		Password:       a.hostPwd,
		Port:           strings.TrimSpace(a.hostPort),
		AllowControl:   a.allowControl,
		AllowClipboard: a.allowClip,
		AllowAudio:     a.allowAudio,
		MuteLocal:      a.muteLocal,
		AllowPrivacy:   &a.allowPrivacy,
		LockOnDisc:     a.lockOnDisc,
		PrivacyExitKey: a.privacyExitKey(),
		VirtualDisplay: a.virtualDisplayMode(),
		Capture:        a.capture,
		Codec:          a.codecPref("host"),
		GPUEncode:      a.gpuEncode,
		NoUDP:          !a.udpEnabled("host"),
		PanelPipe:      agentPipeName(os.Getpid()),
		OwnerSID:       currentUserSID(),
	}
	if t.Capture == "" {
		if v, ok := a.fileCfg.str("host", "capture"); ok {
			t.Capture = strings.TrimSpace(v)
		}
	}
	if len(t.Password) < 6 {
		return t, errors.New("访问密码至少 6 位")
	}
	if n, err := strconv.Atoi(t.Port); err != nil || n < 1 || n > 65535 {
		return t, fmt.Errorf("端口无效：%s", t.Port)
	}
	if a.publicEnabled() {
		cfg, err := a.transportConfig()
		if err != nil {
			return t, err
		}
		t.Public = true
		t.Net = cfg
	}
	return t, nil
}

// startTempService turns the temporary system service on. confirm shows the
// explanation first (the menu); the [host] temp_service switch skips it.
func (a *App) startTempService(confirm bool) {
	if a.tempActive || a.tempBusy {
		return
	}
	if service.Query().Installed {
		a.logf("本机已安装正式系统服务，不需要临时系统服务")
		if confirm {
			a.msgBox("main", "临时系统服务", "本机已安装正式系统服务，锁屏 / UAC 界面本来就可以远程操作，不需要临时服务。", walk.MsgBoxIconInformation)
		}
		return
	}
	if st := service.QueryTemp(); st.Running && st.OwnerPID != uint32(os.Getpid()) && service.ProcessAlive(st.OwnerPID) {
		msg := fmt.Sprintf("另一个正在运行的远程协助程序（PID %d）已开启临时系统服务，本机已可被连接。", st.OwnerPID)
		a.logf("%s", msg)
		if confirm {
			a.msgBox("main", "临时系统服务", msg, walk.MsgBoxIconInformation)
		}
		return
	}
	if a.requireAccept {
		msg := "临时系统服务没有界面，无法弹出「每次连接需本机点击接受」的提示。\n请先在设置里关闭该选项，再开启临时系统服务。"
		a.logf("未开启临时系统服务：已开启「每次连接需本机点击接受」")
		if confirm {
			a.msgBox("main", "临时系统服务", msg, walk.MsgBoxIconWarning)
		}
		return
	}
	t, err := a.buildTempSettings()
	if err != nil {
		a.logf("无法开启临时系统服务：%v", err)
		if confirm {
			a.msgBox("main", "临时系统服务", "无法开启临时系统服务："+err.Error(), walk.MsgBoxIconError)
		} else {
			a.tempNote = "临时系统服务未开启：" + err.Error()
			a.refreshHostView()
		}
		return
	}
	if confirm {
		msg := "开启后，本次运行期间由一个临时系统服务（SYSTEM 权限）作为被控端，对方可以看到并操作锁屏、UAC 弹窗和登录界面。\n\n" +
			"• 需要点一次 UAC「是」；\n" +
			"• ID 和密码保持不变，期间不能「换一个」密码，当前已连接的对方会断开、需重新连接；\n" +
			"• 对方能在锁屏时操作本机，请只把密码告诉信任的人；\n" +
			"• 退出程序时临时服务自动停止并删除，不会常驻。\n\n" +
			"部分安全软件会拦截创建服务，出现提示时请选择允许。继续吗？"
		if a.msgBox("main", "开启临时系统服务", msg, walk.MsgBoxYesNo|walk.MsgBoxIconQuestion) != walk.DlgCmdYes {
			return
		}
	}
	data, err := json.Marshal(t)
	if err != nil {
		a.logf("无法开启临时系统服务：%v", err)
		return
	}

	exe, err := os.Executable()
	if err != nil {
		a.logf("无法开启临时系统服务：%v", err)
		return
	}
	if abs, err := filepath.Abs(exe); err == nil {
		exe = abs
	}

	// The agent needs the port and the ID: give them up first.
	wasRunning := a.hostRunning
	if wasRunning {
		a.stopHostQuiet()
	}
	a.tempBusy = true
	a.setHostStatus("正在开启临时系统服务…", colorIdle)
	a.logf("正在开启临时系统服务（需要管理员授权）…")
	pid := uint32(os.Getpid())
	sid := currentUserSID()
	owner := uintptr(a.mw.Handle())

	go func() {
		var runErr error
		if platform.SelfElevated() {
			// Already administrator (run_as_admin): no prompt needed.
			runErr = service.StartTemp(exe, data, pid, sid)
		} else {
			runErr = a.runTempHelper(owner, exe, data, pid, sid)
		}
		a.mw.Synchronize(func() { a.tempStarted(runErr, wasRunning, confirm) })
	}()
}

// runTempHelper hands the request to the elevated helper through a file in
// the user's own profile (deleted by the helper as soon as it is read) and
// waits for its result.
func (a *App) runTempHelper(owner uintptr, exe string, data []byte, pid uint32, sid string) error {
	dir, err := configDir()
	if err != nil {
		return err
	}
	tag := service.RandomToken()
	req := filepath.Join(dir, "tmpsvc_req_"+tag+".json")
	res := filepath.Join(dir, "tmpsvc_res_"+tag+".txt")
	if err := os.WriteFile(req, data, 0o600); err != nil {
		return fmt.Errorf("写入请求失败：%w", err)
	}
	defer os.Remove(req)
	defer os.Remove(res)
	args := fmt.Sprintf("-temp-service-start -owner-pid %d -settings %s -result %s", pid, syscall.EscapeArg(req), syscall.EscapeArg(res))
	if sid != "" {
		args += " -owner-sid " + sid
	}
	code, err := service.RunElevatedWait(owner, exe, args, tempHelperTimeout)
	if err != nil {
		return err
	}
	out, _ := os.ReadFile(res)
	switch {
	case code == tempHelperOK && string(out) == "ok":
		return nil
	case len(out) > 0 && string(out) != "ok":
		return errors.New(string(out))
	}
	// The helper vanished without a word: something ended it.
	return fmt.Errorf("提权后的进程异常结束（退出代码 %d），可能被安全软件拦截", code)
}

// tempStarted finishes startTempService on the UI thread.
func (a *App) tempStarted(err error, wasRunning, interactive bool) {
	a.tempBusy = false
	if err != nil {
		var msg string
		switch {
		case errors.Is(err, service.ErrUACCancelled):
			msg = "已取消：没有获得管理员授权，临时系统服务未开启。锁屏 / UAC 界面仍无法远程查看。"
		default:
			msg = "临时系统服务开启失败：" + err.Error()
		}
		a.logf("%s", msg)
		if !interactive {
			// The automatic start at program start (v1.21 default): never a
			// dialog, just a note on the host status line and its tooltip;
			// the next start asks again.
			if errors.Is(err, service.ErrUACCancelled) {
				a.tempNote = "本次启动未获得管理员授权，临时系统服务未开启，锁屏 / UAC 界面无法远程查看"
			} else {
				a.tempNote = msg
			}
		}
		if wasRunning {
			a.startHost()
		} else {
			a.refreshHostView()
		}
		if interactive {
			a.msgBox("main", "临时系统服务", msg, walk.MsgBoxIconWarning)
		}
		a.refreshServiceStatus()
		return
	}
	a.tempActive = true
	a.tempNote = ""
	a.logf("临时系统服务已开启：锁屏、UAC 界面可远程查看和操作；退出程序时自动删除（日志见 mxpy_rd_logs 中的 service / agent 日志）")
	a.refreshServiceStatus()
	a.refreshHostView()
	a.watchTempService()
}

// watchTempService brings the window's host back when the temporary service
// stops behind our back (security software, someone stopping it in
// services.msc).
func (a *App) watchTempService() {
	stop := make(chan struct{})
	a.tempWatchStop = stop
	a.watchAgentPipe(stop)
	go func() {
		misses := 0
		for {
			select {
			case <-stop:
				return
			case <-time.After(3 * time.Second):
			}
			if service.QueryTemp().Running {
				misses = 0
				continue
			}
			misses++
			if misses < 2 {
				continue
			}
			a.mw.Synchronize(func() {
				if a.tempWatchStop != stop {
					return
				}
				a.tempWatchStop = nil
				close(stop)
				a.applyAgentState(agentState{})
				a.tempActive = false
				a.logf("临时系统服务已意外停止（可能被安全软件结束），恢复为普通被控端；锁屏 / UAC 界面将无法远程查看")
				a.refreshServiceStatus()
				a.startHost()
			})
			return
		}
	}()
}

// stopTempService turns the temporary service off; restart brings the
// window's own host back.
func (a *App) stopTempService(restart bool) {
	if a.tempWatchStop != nil {
		close(a.tempWatchStop)
		a.tempWatchStop = nil
	}
	a.applyAgentState(agentState{})
	if err := service.StopTemp(); err != nil {
		a.logf("关闭临时系统服务失败：%v", err)
	} else {
		a.logf("临时系统服务已关闭并删除")
	}
	a.tempActive = false
	a.refreshServiceStatus()
	if restart {
		a.startHost()
	} else {
		a.refreshHostView()
	}
}

// cleanupTempService runs at start: a temporary service whose program is
// gone (crash, kill, power loss) is removed. One owned by another running
// instance is left alone.
func (a *App) cleanupTempService() {
	st := service.QueryTemp()
	if !st.Installed {
		return
	}
	if st.Running && st.OwnerPID != 0 && st.OwnerPID != uint32(os.Getpid()) && service.ProcessAlive(st.OwnerPID) {
		a.logf("另一个远程协助程序（PID %d）已开启临时系统服务，本机由它作为被控端", st.OwnerPID)
		return
	}
	if err := service.StopTemp(); err != nil {
		a.logf("发现上次残留的临时系统服务，清理失败：%v（下次开启临时服务时会自动清理）", err)
		return
	}
	a.logf("已清理上次残留的临时系统服务")
}

// shutdownTempService stops our temporary service when the program exits.
// The service would notice by itself; this just makes it immediate.
func (a *App) shutdownTempService() {
	if !a.tempActive {
		return
	}
	if a.tempWatchStop != nil {
		close(a.tempWatchStop)
		a.tempWatchStop = nil
	}
	done := make(chan struct{})
	go func() {
		_ = service.StopTemp()
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(5 * time.Second):
	}
	a.tempActive = false
}

// wantsTempService reads [host] temp_service (default true since v1.21:
// every start asks for the temporary system service once).
func (a *App) wantsTempService() bool {
	if a.fileCfg == nil {
		return true
	}
	v, ok := a.fileCfg.boolean("host", "temp_service")
	return !ok || v
}

func currentUserSID() string {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return ""
	}
	return u.User.Sid.String()
}
