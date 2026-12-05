//go:build windows

package service

// Temporary system service (v1.20, like RustDesk's "portable service").
//
// The lock screen and the UAC secure desktop can only be read by SYSTEM. When
// the permanent service is not installed, the user can allow it for this run
// only: one UAC prompt starts an elevated helper (-temp-service-start) that
// registers the service "mxpyrd_temp" (demand start) and starts it. The
// service runs the same agent the permanent service runs (-agent as SYSTEM in
// the console session, supervisor.launch), but hands it the settings of the
// window (same password, port, ID) over a pipe instead of the config file.
//
// Nothing outlives the program:
//   - the service marks itself for deletion as soon as it runs, so the SCM
//     removes it when it stops, however it stops (and at the next boot after
//     a power loss);
//   - it watches the window process (-owner-pid) and stops when it exits,
//     including a crash or a kill;
//   - the agent watches both the service and the window (-watch-pid) and
//     exits with either;
//   - the settings file the helper writes for the service (SYSTEM and
//     Administrators only) is read and deleted when the service starts;
//   - the window user gets stop/delete rights on the service, so the window
//     stops it on exit and removes a leftover one at the next start without
//     another UAC prompt;
//   - the helper removes any leftover service and settings file first.

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc"
	"golang.org/x/sys/windows/svc/mgr"
)

const (
	// TempName is the temporary service's name.
	TempName = "mxpyrd_temp"
	// TempDisplayName is shown in services.msc while it runs.
	TempDisplayName = "墨雪飘影远程临时服务（程序退出即删除）"
	tempDescription = "墨雪飘影远程在本次运行中临时以系统权限显示和操作锁屏、UAC 界面；程序退出时自动停止并删除。"
)

// TempState describes the temporary service.
type TempState struct {
	Installed bool
	Running   bool
	OwnerPID  uint32 // window process that owns it (from its command line), 0 if unknown
}

// QueryTemp reads the temporary service's state with the rights every user
// has.
func QueryTemp() TempState {
	scm, err := windows.OpenSCManager(nil, nil, windows.SC_MANAGER_CONNECT)
	if err != nil {
		return TempState{}
	}
	defer windows.CloseServiceHandle(scm)
	name, _ := windows.UTF16PtrFromString(TempName)
	h, err := windows.OpenService(scm, name, windows.SERVICE_QUERY_STATUS|windows.SERVICE_QUERY_CONFIG)
	if err != nil {
		h, err = windows.OpenService(scm, name, windows.SERVICE_QUERY_STATUS)
		if err != nil {
			return TempState{}
		}
	}
	defer windows.CloseServiceHandle(h)
	st := TempState{Installed: true}
	var ss windows.SERVICE_STATUS
	if windows.QueryServiceStatus(h, &ss) == nil {
		st.Running = ss.CurrentState == windows.SERVICE_RUNNING || ss.CurrentState == windows.SERVICE_START_PENDING
	}
	st.OwnerPID = ownerFromConfig(h)
	return st
}

func ownerFromConfig(h windows.Handle) uint32 {
	var need uint32
	_ = windows.QueryServiceConfig(h, nil, 0, &need)
	if need == 0 {
		return 0
	}
	buf := make([]byte, need)
	cfg := (*windows.QUERY_SERVICE_CONFIG)(unsafe.Pointer(&buf[0]))
	if windows.QueryServiceConfig(h, cfg, need, &need) != nil {
		return 0
	}
	return ParseOwnerPID(windows.UTF16PtrToString(cfg.BinaryPathName))
}

// ParseOwnerPID finds "-owner-pid N" in a service command line.
func ParseOwnerPID(cmd string) uint32 {
	f := strings.Fields(cmd)
	for i, s := range f {
		s = strings.TrimLeft(s, "-")
		if s == "owner-pid" && i+1 < len(f) {
			n, _ := strconv.ParseUint(strings.Trim(f[i+1], `"`), 10, 32)
			return uint32(n)
		}
		if strings.HasPrefix(s, "owner-pid=") {
			n, _ := strconv.ParseUint(strings.Trim(s[len("owner-pid="):], `"`), 10, 32)
			return uint32(n)
		}
	}
	return 0
}

// ProcessAlive reports whether process pid exists.
func ProcessAlive(pid uint32) bool {
	if pid == 0 {
		return false
	}
	h, err := windows.OpenProcess(windows.SYNCHRONIZE|windows.PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
	if err != nil {
		// Access denied still means it exists.
		return errors.Is(err, windows.ERROR_ACCESS_DENIED)
	}
	defer windows.CloseHandle(h)
	r, _ := windows.WaitForSingleObject(h, 0)
	return r == uint32(windows.WAIT_TIMEOUT)
}

// StopTemp stops the temporary service and removes it. The window user may
// do this without administrator rights (StartTemp grants them stop and
// delete on this one service). It returns nil when there is nothing to stop.
func StopTemp() error {
	scm, err := windows.OpenSCManager(nil, nil, windows.SC_MANAGER_CONNECT)
	if err != nil {
		return fmt.Errorf("连接服务管理器失败：%w", err)
	}
	defer windows.CloseServiceHandle(scm)
	name, _ := windows.UTF16PtrFromString(TempName)
	h, err := windows.OpenService(scm, name, windows.SERVICE_STOP|windows.SERVICE_QUERY_STATUS|windows.DELETE)
	if err != nil {
		if errors.Is(err, windows.ERROR_SERVICE_DOES_NOT_EXIST) {
			return nil
		}
		if errors.Is(err, windows.ERROR_ACCESS_DENIED) {
			return errors.New("没有权限停止临时服务（可能由其他用户开启）")
		}
		return err
	}
	defer windows.CloseServiceHandle(h)
	var ss windows.SERVICE_STATUS
	if windows.QueryServiceStatus(h, &ss) == nil && ss.CurrentState != windows.SERVICE_STOPPED {
		_ = windows.ControlService(h, windows.SERVICE_CONTROL_STOP, &ss)
	}
	if err := windows.DeleteService(h); err != nil && !errors.Is(err, windows.ERROR_SERVICE_MARKED_FOR_DELETE) {
		return fmt.Errorf("删除临时服务失败：%w", err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if windows.QueryServiceStatus(h, &ss) != nil || ss.CurrentState == windows.SERVICE_STOPPED {
			return nil
		}
		time.Sleep(200 * time.Millisecond)
	}
	return errors.New("等待临时服务停止超时")
}

// TempError is a failure of StartTemp with the message for the user.
type TempError struct {
	Msg string
	Err error
}

func (e *TempError) Error() string {
	if e.Err == nil {
		return e.Msg
	}
	return e.Msg + "（" + e.Err.Error() + "）"
}

func (e *TempError) Unwrap() error { return e.Err }

func tempErr(msg string, err error) error { return &TempError{Msg: msg, Err: err} }

// blockedHint explains an access-denied from the service manager.
const blockedHint = "可能被安全软件（360、火绒、电脑管家等）或组策略拦截；请在安全软件中允许本程序，或改为安装正式系统服务"

// StartTemp registers and starts the temporary service for exe, which hands
// settings (opaque bytes, the agent's settings) to the agent. ownerPID is
// the window process; ownerSID (string SID, may be empty) gets the right to
// stop and delete the service. Needs administrator.
func StartTemp(exe string, settings []byte, ownerPID uint32, ownerSID string) error {
	if !IsAdmin() {
		return tempErr("需要管理员权限", nil)
	}
	m, err := mgr.Connect()
	if err != nil {
		return tempErr("连接服务管理器失败", err)
	}
	defer m.Disconnect()

	if s, err := m.OpenService(Name); err == nil {
		s.Close()
		return tempErr("本机已安装正式系统服务，不需要临时服务", nil)
	}

	// A leftover from an earlier run (or a stuck one): remove it first.
	if s, err := m.OpenService(TempName); err == nil {
		owner := uint32(0)
		if c, cerr := s.Config(); cerr == nil {
			owner = ParseOwnerPID(c.BinaryPathName)
		}
		st, _ := s.Query()
		if st.State != svc.Stopped && owner != 0 && owner != ownerPID && ProcessAlive(owner) {
			s.Close()
			return tempErr(fmt.Sprintf("另一个正在运行的远程协助程序（PID %d）已开启临时服务", owner), nil)
		}
		_ = stopAndWait(s)
		_ = s.Delete()
		s.Close()
	}
	cleanTempSettings()

	path, err := writeTempSettings(settings)
	if err != nil {
		return tempErr("保存临时服务设置失败", err)
	}
	removeFile := func() { _ = os.Remove(path) }

	cfg := mgr.Config{
		ServiceType:  windows.SERVICE_WIN32_OWN_PROCESS,
		StartType:    mgr.StartManual,
		ErrorControl: mgr.ErrorIgnore,
		DisplayName:  TempDisplayName,
		Description:  tempDescription,
	}
	args := []string{"-temp-service", "-owner-pid", strconv.FormatUint(uint64(ownerPID), 10), "-settings", path}
	var s *mgr.Service
	deadline := time.Now().Add(10 * time.Second)
	for {
		s, err = m.CreateService(TempName, exe, cfg, args...)
		if err == nil || !errors.Is(err, windows.ERROR_SERVICE_MARKED_FOR_DELETE) || time.Now().After(deadline) {
			break
		}
		// The previous one is still going away (a handle is open).
		time.Sleep(300 * time.Millisecond)
	}
	if err != nil {
		removeFile()
		switch {
		case errors.Is(err, windows.ERROR_ACCESS_DENIED):
			return tempErr("创建临时服务被拒绝："+blockedHint, err)
		case errors.Is(err, windows.ERROR_SERVICE_MARKED_FOR_DELETE):
			return tempErr("上一次的临时服务还没删除完，请稍后再试或重启电脑", err)
		}
		return tempErr("创建临时服务失败："+blockedHint, err)
	}
	defer s.Close()

	if ownerSID != "" {
		if err := grantOwner(s.Handle, ownerSID); err != nil {
			// Not fatal: the service still stops with the program.
			fmt.Fprintln(os.Stderr, err)
		}
	}

	if err := s.Start(); err != nil {
		_ = s.Delete()
		removeFile()
		switch {
		case errors.Is(err, windows.ERROR_ACCESS_DENIED):
			return tempErr("启动临时服务被拒绝："+blockedHint, err)
		case errors.Is(err, windows.ERROR_SERVICE_REQUEST_TIMEOUT):
			return tempErr("临时服务启动超时（程序可能被安全软件拦截）", err)
		}
		return tempErr("启动临时服务失败", err)
	}
	until := time.Now().Add(15 * time.Second)
	for time.Now().Before(until) {
		st, err := s.Query()
		if err != nil {
			break
		}
		switch st.State {
		case svc.Running:
			return nil
		case svc.Stopped:
			_ = s.Delete()
			removeFile()
			return tempErr("临时服务启动后立即退出，请查看 mxpy_rd_logs 中的 service 日志", nil)
		}
		time.Sleep(200 * time.Millisecond)
	}
	_ = stopAndWait(s)
	_ = s.Delete()
	removeFile()
	return tempErr("临时服务没有进入运行状态", nil)
}

// grantOwner lets the window user stop, query and delete the service (but not
// start or reconfigure it).
func grantOwner(h windows.Handle, sid string) error {
	if _, err := windows.StringToSid(sid); err != nil {
		return err
	}
	// SY / BA as in the default service descriptor, IU / SU may query, the
	// owner may also stop (WP) and delete (SD).
	sddl := "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)" +
		"(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)(A;;CCLCSWWPLOCRSDRC;;;" + sid + ")"
	sd, err := windows.SecurityDescriptorFromString(sddl)
	if err != nil {
		return err
	}
	dacl, _, err := sd.DACL()
	if err != nil {
		return err
	}
	return windows.SetSecurityInfo(h, windows.SE_SERVICE, windows.DACL_SECURITY_INFORMATION, nil, nil, dacl, nil)
}

// tempSettingsDir is where the helper leaves the settings for the service:
// %ProgramData%\mxpy_rd\tmpsvc, readable by SYSTEM and Administrators only.
func tempSettingsDir() string {
	// The known folder, not %ProgramData%: the helper and the service run
	// with different environments.
	base, err := windows.KnownFolderPath(windows.FOLDERID_ProgramData, 0)
	if err != nil || base == "" {
		base = os.Getenv("ProgramData")
	}
	if base == "" {
		base = `C:\ProgramData`
	}
	return filepath.Join(base, "mxpy_rd", "tmpsvc")
}

const protectedDirSDDL = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"

func writeTempSettings(data []byte) (string, error) {
	dir := tempSettingsDir()
	if err := os.MkdirAll(filepath.Dir(dir), 0o755); err != nil {
		return "", err
	}
	sd, err := windows.SecurityDescriptorFromString(protectedDirSDDL)
	if err != nil {
		return "", err
	}
	sa := windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(sa))
	dirp, _ := windows.UTF16PtrFromString(dir)
	if err := windows.CreateDirectory(dirp, &sa); err != nil && !errors.Is(err, windows.ERROR_ALREADY_EXISTS) {
		return "", err
	}
	// An existing directory may have been created by someone else: force
	// the protected ACL on it.
	if dacl, _, err := sd.DACL(); err == nil {
		_ = windows.SetNamedSecurityInfo(dir, windows.SE_FILE_OBJECT,
			windows.DACL_SECURITY_INFORMATION|windows.PROTECTED_DACL_SECURITY_INFORMATION, nil, nil, dacl, nil)
	}
	var rnd [8]byte
	_, _ = rand.Read(rnd[:])
	path := filepath.Join(dir, "s_"+hex.EncodeToString(rnd[:])+".dat")
	f, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return "", err
	}
	if _, err := f.Write(data); err != nil {
		f.Close()
		os.Remove(path)
		return "", err
	}
	return path, f.Close()
}

// cleanTempSettings removes settings files left by a temporary service that
// never started (power loss between the helper and the service).
func cleanTempSettings() {
	dir := tempSettingsDir()
	ents, err := os.ReadDir(dir)
	if err != nil {
		return
	}
	for _, e := range ents {
		if strings.HasPrefix(e.Name(), "s_") && strings.HasSuffix(e.Name(), ".dat") {
			_ = os.Remove(filepath.Join(dir, e.Name()))
		}
	}
}

// RunTemp serves the service control manager as the temporary service.
func RunTemp(settingsPath string, ownerPID uint32) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	lg := openLog(filepath.Dir(exe))
	defer lg.close()
	h := &tempHandler{exe: exe, settingsPath: settingsPath, owner: ownerPID, log: lg}
	return svc.Run(TempName, h)
}

type tempHandler struct {
	exe          string
	settingsPath string
	owner        uint32
	log          *logger
}

// isTempSettingsPath accepts only files in the protected directory.
func isTempSettingsPath(p string) bool {
	abs, err := filepath.Abs(p)
	if err != nil {
		return false
	}
	return strings.EqualFold(filepath.Dir(abs), tempSettingsDir()) && strings.HasPrefix(filepath.Base(abs), "s_")
}

func (h *tempHandler) Execute(_ []string, req <-chan svc.ChangeRequest, status chan<- svc.Status) (bool, uint32) {
	status <- svc.Status{State: svc.StartPending}
	h.log.printf("临时系统服务启动（程序 PID %d，%s）", h.owner, h.exe)

	// Removed by the SCM once stopped, whatever happens next.
	if err := deleteSelf(); err != nil {
		h.log.printf("标记临时服务删除失败：%v", err)
	}

	var settings []byte
	if isTempSettingsPath(h.settingsPath) {
		data, err := os.ReadFile(h.settingsPath)
		if err != nil {
			h.log.printf("读取临时服务设置失败：%v", err)
		}
		settings = data
	} else {
		h.log.printf("临时服务设置路径无效：%s（应在 %s）", h.settingsPath, tempSettingsDir())
	}
	_ = os.Remove(h.settingsPath)
	if len(settings) == 0 {
		h.log.printf("没有设置，临时系统服务退出")
		return false, 1
	}

	ownerH, err := windows.OpenProcess(windows.SYNCHRONIZE, false, h.owner)
	if err != nil {
		h.log.printf("程序（PID %d）已不在运行，临时系统服务退出", h.owner)
		return false, 1
	}
	defer windows.CloseHandle(ownerH)

	stop := make(chan struct{})
	var wg sync.WaitGroup
	if err := (&handler{log: h.log}).startSAS(stop, &wg); err != nil {
		h.log.printf("Ctrl+Alt+Del 通道初始化失败：%v", err)
	}
	args := fmt.Sprintf("-agent -settings-stdin -watch-pid %d,%d", windows.GetCurrentProcessId(), h.owner)
	sup := &supervisor{exe: h.exe, args: args, stdin: settings, log: h.log, kick: make(chan struct{}, 1), stop: stop}
	wg.Add(1)
	go func() {
		defer wg.Done()
		sup.loop()
	}()

	ownerGone := make(chan struct{})
	go func() {
		_, _ = windows.WaitForSingleObject(ownerH, windows.INFINITE)
		close(ownerGone)
	}()

	status <- svc.Status{State: svc.Running, Accepts: svc.AcceptStop | svc.AcceptShutdown | svc.AcceptSessionChange}
	h.log.printf("临时系统服务运行中：锁屏 / UAC 界面可远程查看和操作，程序退出时自动删除")
	finish := func(why string) {
		status <- svc.Status{State: svc.StopPending}
		close(stop)
		wg.Wait()
		h.log.printf("临时系统服务停止：%s", why)
	}
	for {
		select {
		case <-ownerGone:
			finish("程序已退出")
			return false, 0
		case c := <-req:
			switch c.Cmd {
			case svc.Interrogate:
				status <- c.CurrentStatus
			case svc.SessionChange:
				sup.poke()
			case svc.Stop, svc.Shutdown:
				finish("收到停止请求")
				return false, 0
			}
		}
	}
}

// deleteSelf marks the temporary service for deletion.
func deleteSelf() error {
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	s, err := m.OpenService(TempName)
	if err != nil {
		return err
	}
	defer s.Close()
	if err := s.Delete(); err != nil && !errors.Is(err, windows.ERROR_SERVICE_MARKED_FOR_DELETE) {
		return err
	}
	return nil
}

// WatchProcesses calls onExit (once) when any of the processes exits or
// cannot be opened. The temporary service's agent uses it to follow the
// service and the window.
func WatchProcesses(pids []uint32, onExit func(pid uint32)) {
	for _, pid := range pids {
		pid := pid
		h, err := windows.OpenProcess(windows.SYNCHRONIZE, false, pid)
		if err != nil {
			go onExit(pid)
			return
		}
		go func() {
			defer windows.CloseHandle(h)
			_, _ = windows.WaitForSingleObject(h, windows.INFINITE)
			onExit(pid)
		}()
	}
}

// RandomToken is used for unique helper file names.
func RandomToken() string {
	var b [6]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

var (
	modShell32          = windows.NewLazySystemDLL("shell32.dll")
	procShellExecuteExW = modShell32.NewProc("ShellExecuteExW")
)

type shellExecuteInfo struct {
	cbSize       uint32
	fMask        uint32
	hwnd         uintptr
	lpVerb       *uint16
	lpFile       *uint16
	lpParameters *uint16
	lpDirectory  *uint16
	nShow        int32
	hInstApp     uintptr
	lpIDList     uintptr
	lpClass      *uint16
	hkeyClass    uintptr
	dwHotKey     uint32
	hIcon        uintptr
	hProcess     windows.Handle
}

const seeMaskNoCloseProcess = 0x00000040

// ErrUACCancelled is returned when the user declined the UAC prompt.
var ErrUACCancelled = errors.New("用户取消了管理员授权")

// RunElevatedWait starts exe with args through the UAC prompt, waits up to
// timeout for it to exit and returns its exit code.
func RunElevatedWait(owner uintptr, exe, args string, timeout time.Duration) (uint32, error) {
	verb, _ := windows.UTF16PtrFromString("runas")
	file, _ := windows.UTF16PtrFromString(exe)
	params, _ := windows.UTF16PtrFromString(args)
	dir, _ := windows.UTF16PtrFromString(filepath.Dir(exe))
	info := shellExecuteInfo{fMask: seeMaskNoCloseProcess, hwnd: owner, lpVerb: verb, lpFile: file,
		lpParameters: params, lpDirectory: dir, nShow: windows.SW_HIDE}
	info.cbSize = uint32(unsafe.Sizeof(info))
	r, _, e := procShellExecuteExW.Call(uintptr(unsafe.Pointer(&info)))
	if r == 0 {
		if errors.Is(e, windows.ERROR_CANCELLED) {
			return 0, ErrUACCancelled
		}
		return 0, e
	}
	if info.hProcess == 0 {
		return 0, errors.New("没有得到提权进程")
	}
	defer windows.CloseHandle(info.hProcess)
	w, _ := windows.WaitForSingleObject(info.hProcess, uint32(timeout/time.Millisecond))
	if w != windows.WAIT_OBJECT_0 {
		return 0, errors.New("等待提权进程超时")
	}
	var code uint32
	if err := windows.GetExitCodeProcess(info.hProcess, &code); err != nil {
		return 0, err
	}
	return code, nil
}
