//go:build windows

package service

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
	"golang.org/x/sys/windows/svc"
	"golang.org/x/sys/windows/svc/mgr"
)

// IsAdmin reports whether the process runs with an elevated token.
func IsAdmin() bool {
	return windows.GetCurrentProcessToken().IsElevated()
}

// RunElevated starts exe with args through the UAC prompt ("runas"). It
// returns as soon as the elevated process was started.
func RunElevated(exe, args string) error {
	verb, _ := windows.UTF16PtrFromString("runas")
	file, _ := windows.UTF16PtrFromString(exe)
	params, _ := windows.UTF16PtrFromString(args)
	dir, _ := windows.UTF16PtrFromString(filepath.Dir(exe))
	return windows.ShellExecute(0, verb, file, params, dir, windows.SW_SHOWNORMAL)
}

// State describes the installed service.
type State struct {
	Installed bool
	Running   bool
}

// Query reads the service state. It only needs the rights every user has.
func Query() State {
	scm, err := windows.OpenSCManager(nil, nil, windows.SC_MANAGER_CONNECT)
	if err != nil {
		return State{}
	}
	defer windows.CloseServiceHandle(scm)
	name, _ := windows.UTF16PtrFromString(Name)
	h, err := windows.OpenService(scm, name, windows.SERVICE_QUERY_STATUS)
	if err != nil {
		return State{}
	}
	defer windows.CloseServiceHandle(h)
	var st windows.SERVICE_STATUS
	if err := windows.QueryServiceStatus(h, &st); err != nil {
		return State{Installed: true}
	}
	return State{Installed: true, Running: st.CurrentState == windows.SERVICE_RUNNING || st.CurrentState == windows.SERVICE_START_PENDING}
}

// Install registers (or updates) the service for exe with the given config
// file, enables software Ctrl+Alt+Del and starts it. Needs administrator.
func Install(exe, configPath string) error {
	m, err := mgr.Connect()
	if err != nil {
		return fmt.Errorf("连接服务管理器失败（需要管理员权限）：%w", err)
	}
	defer m.Disconnect()

	cfg := mgr.Config{
		DisplayName: DisplayName,
		Description: Description,
		StartType:   mgr.StartAutomatic,
	}
	args := []string{"-service", "-config", configPath}

	s, err := m.OpenService(Name)
	if err == nil {
		// Reinstall: stop, then point it at this exe and config.
		_ = stopAndWait(s)
		cur, cerr := s.Config()
		if cerr == nil {
			cur.DisplayName = cfg.DisplayName
			cur.Description = cfg.Description
			cur.StartType = cfg.StartType
			cur.BinaryPathName = windows.EscapeArg(exe) + " -service -config " + windows.EscapeArg(configPath)
			err = s.UpdateConfig(cur)
		} else {
			err = cerr
		}
		if err != nil {
			s.Close()
			return fmt.Errorf("更新服务配置失败：%w", err)
		}
	} else {
		s, err = m.CreateService(Name, exe, cfg, args...)
		if err != nil {
			return fmt.Errorf("创建服务失败：%w", err)
		}
	}
	defer s.Close()

	_ = s.SetRecoveryActions([]mgr.RecoveryAction{
		{Type: mgr.ServiceRestart, Delay: 5 * time.Second},
		{Type: mgr.ServiceRestart, Delay: 10 * time.Second},
		{Type: mgr.ServiceRestart, Delay: 30 * time.Second},
	}, 24*60*60)

	if err := enableSoftwareSAS(); err != nil {
		// Not fatal: everything but the Ctrl+Alt+Del button still works.
		fmt.Fprintln(os.Stderr, err)
	}

	if err := s.Start(); err != nil {
		return fmt.Errorf("服务已安装，但启动失败：%w", err)
	}
	return nil
}

// Uninstall stops and removes the service. Needs administrator.
func Uninstall() error {
	m, err := mgr.Connect()
	if err != nil {
		return fmt.Errorf("连接服务管理器失败（需要管理员权限）：%w", err)
	}
	defer m.Disconnect()
	s, err := m.OpenService(Name)
	if err != nil {
		return errors.New("服务未安装")
	}
	defer s.Close()
	_ = stopAndWait(s)
	if err := s.Delete(); err != nil {
		return fmt.Errorf("删除服务失败：%w", err)
	}
	return nil
}

func stopAndWait(s *mgr.Service) error {
	st, err := s.Query()
	if err != nil || st.State == svc.Stopped {
		return err
	}
	if _, err := s.Control(svc.Stop); err != nil {
		return err
	}
	deadline := time.Now().Add(15 * time.Second)
	for time.Now().Before(deadline) {
		st, err = s.Query()
		if err != nil || st.State == svc.Stopped {
			return err
		}
		time.Sleep(300 * time.Millisecond)
	}
	return errors.New("等待服务停止超时")
}

// enableSoftwareSAS sets the "Disable or enable software Secure Attention
// Sequence" policy to "Services" when nothing allows it yet. SendSAS silently
// does nothing without it.
func enableSoftwareSAS() error {
	k, _, err := registry.CreateKey(registry.LOCAL_MACHINE,
		`SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System`,
		registry.QUERY_VALUE|registry.SET_VALUE|registry.WOW64_64KEY)
	if err != nil {
		return fmt.Errorf("打开 SAS 策略失败：%w", err)
	}
	defer k.Close()
	if v, _, err := k.GetIntegerValue("SoftwareSASGeneration"); err == nil && (v == 1 || v == 3) {
		return nil
	} else if err == nil && v == 2 {
		// Ease of Access only: add services.
		return k.SetDWordValue("SoftwareSASGeneration", 3)
	}
	return k.SetDWordValue("SoftwareSASGeneration", 1)
}
