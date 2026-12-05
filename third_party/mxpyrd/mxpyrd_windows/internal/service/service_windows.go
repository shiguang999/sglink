//go:build windows

// Package service runs mxpyrd as a Windows service so the host can reach the
// lock screen, UAC prompts and the login screen.
//
// The service itself runs as LocalSystem in session 0, which has no display.
// It starts an "agent" (this same exe with -agent) as SYSTEM inside the active
// console session; the agent is the real host and follows the input desktop
// (see platform.EnableDesktopFollow). The service restarts the agent when it
// exits or when the console session changes (log off, fast user switching,
// an RDP session taking over the console), and generates Ctrl+Alt+Del for it,
// which Windows only allows from a service.
package service

import (
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc"
)

const (
	// Name is the service name in the service control manager.
	Name = "mxpyrd"
	// DisplayName is shown in services.msc.
	DisplayName = "墨雪飘影远程服务"
	// Description is shown in services.msc.
	Description = "以系统权限运行墨雪飘影远程被控端，可显示和操作锁屏、UAC 与登录界面。"

	// SASEventName is the event the agent sets to ask for Ctrl+Alt+Del. Only
	// SYSTEM may open it.
	SASEventName = `Global\mxpyrd_sas`
)

// IsService reports whether the process was started by the service control
// manager.
func IsService() bool {
	ok, err := svc.IsWindowsService()
	return err == nil && ok
}

// Run serves the service control manager until the service is stopped.
func Run(configPath string) error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	lg := openLog(filepath.Dir(exe))
	defer lg.close()
	h := &handler{exe: exe, config: configPath, log: lg}
	return svc.Run(Name, h)
}

type handler struct {
	exe    string
	config string
	log    *logger
}

func (h *handler) Execute(_ []string, req <-chan svc.ChangeRequest, status chan<- svc.Status) (bool, uint32) {
	status <- svc.Status{State: svc.StartPending}
	h.log.printf("服务启动，程序 %s，配置 %s", h.exe, h.config)

	stop := make(chan struct{})
	var wg sync.WaitGroup

	if err := h.startSAS(stop, &wg); err != nil {
		h.log.printf("Ctrl+Alt+Del 通道初始化失败：%v", err)
	}

	sup := &supervisor{exe: h.exe, args: agentArgs(h.config), log: h.log, kick: make(chan struct{}, 1), stop: stop}
	wg.Add(1)
	go func() {
		defer wg.Done()
		sup.loop()
	}()

	status <- svc.Status{State: svc.Running, Accepts: svc.AcceptStop | svc.AcceptShutdown | svc.AcceptSessionChange}
	for c := range req {
		switch c.Cmd {
		case svc.Interrogate:
			status <- c.CurrentStatus
		case svc.SessionChange:
			sup.poke()
		case svc.Stop, svc.Shutdown:
			status <- svc.Status{State: svc.StopPending}
			close(stop)
			wg.Wait()
			h.log.printf("服务已停止")
			return false, 0
		}
	}
	return false, 0
}

// startSAS listens for Ctrl+Alt+Del requests from the agent.
func (h *handler) startSAS(stop <-chan struct{}, wg *sync.WaitGroup) error {
	sd, err := windows.SecurityDescriptorFromString("D:(A;;GA;;;SY)")
	if err != nil {
		return err
	}
	sa := windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(sa))
	name, _ := windows.UTF16PtrFromString(SASEventName)
	ev, err := windows.CreateEvent(&sa, 0, 0, name)
	if err != nil {
		return err
	}
	wg.Add(1)
	go func() {
		defer wg.Done()
		defer windows.CloseHandle(ev)
		for {
			select {
			case <-stop:
				return
			default:
			}
			r, _ := windows.WaitForSingleObject(ev, 500)
			if r != windows.WAIT_OBJECT_0 {
				continue
			}
			if err := sendSAS(); err != nil {
				h.log.printf("发送 Ctrl+Alt+Del 失败：%v", err)
			} else {
				h.log.printf("已发送 Ctrl+Alt+Del")
			}
		}
	}()
	return nil
}

var (
	modSAS      = syscall.NewLazyDLL("sas.dll")
	procSendSAS = modSAS.NewProc("SendSAS")
)

func sendSAS() error {
	if err := procSendSAS.Find(); err != nil {
		return fmt.Errorf("系统不支持 SendSAS（需要 Windows 7 及以上）：%v", err)
	}
	// AsUser = FALSE: the caller is a service.
	procSendSAS.Call(0)
	return nil
}

// agentArgs is the agent command line of the installed service.
func agentArgs(config string) string {
	args := "-agent"
	if config != "" {
		args += " -config " + windows.EscapeArg(config)
	}
	return args
}

// supervisor keeps exactly one agent running in the active console session.
type supervisor struct {
	exe  string
	args string // agent command line after the exe ("-agent -config …")
	// stdin, when set, is written to every agent's standard input (the
	// temporary service hands the agent its settings this way, so the
	// password never sits in a file or on a command line, v1.20).
	stdin []byte
	log   *logger
	kick  chan struct{}
	stop  <-chan struct{}

	proc    windows.Handle
	session uint32
	started time.Time
	exited  chan struct{}
	backoff time.Duration
	next    time.Time
}

func (s *supervisor) poke() {
	select {
	case s.kick <- struct{}{}:
	default:
	}
}

const noSession = 0xFFFFFFFF

func (s *supervisor) loop() {
	s.backoff = time.Second
	for {
		s.reconcile()
		select {
		case <-s.stop:
			s.kill("服务停止")
			return
		case <-s.kick:
		case <-s.exitedCh():
		case <-time.After(2 * time.Second):
		}
	}
}

func (s *supervisor) exitedCh() <-chan struct{} {
	if s.exited == nil {
		return nil
	}
	return s.exited
}

func (s *supervisor) running() bool {
	if s.proc == 0 {
		return false
	}
	select {
	case <-s.exited:
		var code uint32
		_ = windows.GetExitCodeProcess(s.proc, &code)
		windows.CloseHandle(s.proc)
		s.proc = 0
		s.exited = nil
		life := time.Since(s.started)
		s.log.printf("被控端进程退出（代码 %d，运行 %s）", code, life.Round(time.Second))
		if life < 15*time.Second {
			// Crashing on start (bad config, port taken): slow down.
			s.backoff *= 2
			if s.backoff > 30*time.Second {
				s.backoff = 30 * time.Second
			}
		} else {
			s.backoff = time.Second
		}
		s.next = time.Now().Add(s.backoff)
		return false
	default:
		return true
	}
}

func (s *supervisor) reconcile() {
	sid := windows.WTSGetActiveConsoleSessionId()
	if s.running() {
		if sid == s.session {
			return
		}
		s.kill(fmt.Sprintf("控制台会话切换 %d → %d", s.session, sid))
		s.next = time.Time{}
	}
	if sid == noSession || time.Now().Before(s.next) {
		return
	}
	if err := s.launch(sid); err != nil {
		s.log.printf("在会话 %d 启动被控端失败：%v", sid, err)
		s.next = time.Now().Add(5 * time.Second)
	}
}

func (s *supervisor) kill(reason string) {
	if s.proc == 0 {
		return
	}
	s.log.printf("结束被控端进程：%s", reason)
	_ = windows.TerminateProcess(s.proc, 0)
	_, _ = windows.WaitForSingleObject(s.proc, 5000)
	windows.CloseHandle(s.proc)
	s.proc = 0
	s.exited = nil
}

// launch starts "<exe> <args>" (the agent) as SYSTEM in session sid.
func (s *supervisor) launch(sid uint32) error {
	var self windows.Token
	if err := windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_ALL_ACCESS, &self); err != nil {
		return fmt.Errorf("OpenProcessToken: %w", err)
	}
	defer self.Close()

	var tok windows.Token
	if err := windows.DuplicateTokenEx(self, windows.MAXIMUM_ALLOWED, nil, windows.SecurityIdentification, windows.TokenPrimary, &tok); err != nil {
		return fmt.Errorf("DuplicateTokenEx: %w", err)
	}
	defer tok.Close()
	if err := windows.SetTokenInformation(tok, windows.TokenSessionId, (*byte)(unsafe.Pointer(&sid)), 4); err != nil {
		return fmt.Errorf("SetTokenInformation: %w", err)
	}

	var env *uint16
	if err := windows.CreateEnvironmentBlock(&env, tok, false); err == nil {
		defer windows.DestroyEnvironmentBlock(env)
	}

	cmd := windows.EscapeArg(s.exe) + " " + s.args
	cmdp, _ := windows.UTF16PtrFromString(cmd)
	exep, _ := windows.UTF16PtrFromString(s.exe)
	dirp, _ := windows.UTF16PtrFromString(filepath.Dir(s.exe))
	desk, _ := windows.UTF16PtrFromString(`winsta0\default`)

	si := windows.StartupInfo{Desktop: desk, Flags: windows.STARTF_USESHOWWINDOW, ShowWindow: windows.SW_HIDE}
	si.Cb = uint32(unsafe.Sizeof(si))
	inherit := false
	var pipeR, pipeW windows.Handle
	if s.stdin != nil {
		sa := windows.SecurityAttributes{InheritHandle: 1}
		sa.Length = uint32(unsafe.Sizeof(sa))
		if err := windows.CreatePipe(&pipeR, &pipeW, &sa, uint32(len(s.stdin)+4096)); err != nil {
			return fmt.Errorf("CreatePipe: %w", err)
		}
		// Only the read end goes to the agent.
		_ = windows.SetHandleInformation(pipeW, windows.HANDLE_FLAG_INHERIT, 0)
		si.Flags |= windows.STARTF_USESTDHANDLES
		si.StdInput = pipeR
		inherit = true
	}
	var pi windows.ProcessInformation
	flags := uint32(windows.CREATE_UNICODE_ENVIRONMENT | windows.CREATE_NO_WINDOW)
	err := windows.CreateProcessAsUser(tok, exep, cmdp, nil, nil, inherit, flags, env, dirp, &si, &pi)
	if pipeR != 0 {
		windows.CloseHandle(pipeR)
	}
	if err != nil {
		if pipeW != 0 {
			windows.CloseHandle(pipeW)
		}
		return fmt.Errorf("CreateProcessAsUser: %w", err)
	}
	windows.CloseHandle(pi.Thread)
	if pipeW != 0 {
		data := s.stdin
		go func() {
			var n uint32
			for len(data) > 0 {
				if windows.WriteFile(pipeW, data, &n, nil) != nil || n == 0 {
					break
				}
				data = data[n:]
			}
			windows.CloseHandle(pipeW)
		}()
	}

	s.proc = pi.Process
	s.session = sid
	s.started = time.Now()
	exited := make(chan struct{})
	s.exited = exited
	go func(h windows.Handle) {
		_, _ = windows.WaitForSingleObject(h, windows.INFINITE)
		close(exited)
	}(pi.Process)
	s.log.printf("被控端已在会话 %d 启动（PID %d）", sid, pi.ProcessId)
	return nil
}

// logger appends to mxpy_rd_logs\service_<date>.log next to the exe.
type logger struct {
	mu sync.Mutex
	f  *os.File
}

func openLog(dir string) *logger {
	lg := &logger{}
	d := filepath.Join(dir, "mxpy_rd_logs")
	if err := os.MkdirAll(d, 0o755); err != nil {
		return lg
	}
	f, err := os.OpenFile(filepath.Join(d, "service_"+time.Now().Format("20060102")+".log"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return lg
	}
	if fi, err := f.Stat(); err == nil && fi.Size() == 0 {
		_, _ = f.Write([]byte{0xEF, 0xBB, 0xBF})
	}
	lg.f = f
	return lg
}

func (l *logger) printf(format string, args ...interface{}) {
	if l == nil || l.f == nil {
		return
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	fmt.Fprintf(l.f, "%s  %s\r\n", time.Now().Format("2006-01-02 15:04:05"), fmt.Sprintf(format, args...))
}

func (l *logger) close() {
	if l != nil && l.f != nil {
		l.f.Close()
	}
}

// RequestSAS asks the running service for Ctrl+Alt+Del. It works from the
// agent (SYSTEM); other callers are denied by the event's ACL.
func RequestSAS() error {
	name, _ := windows.UTF16PtrFromString(SASEventName)
	ev, err := windows.OpenEvent(windows.EVENT_MODIFY_STATE, false, name)
	if err != nil {
		return fmt.Errorf("系统服务未运行：%v", err)
	}
	defer windows.CloseHandle(ev)
	return windows.SetEvent(ev)
}
