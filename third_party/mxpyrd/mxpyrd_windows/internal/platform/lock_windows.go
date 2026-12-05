//go:build windows

package platform

import (
	"errors"
	"fmt"
	"runtime"
	"syscall"
	"time"
	"unsafe"
)

// Remote lock (v1.21).
//
// LockWorkStation only works from a process on the interactive desktop of
// the logged-on session. The window host is exactly that. The service agent
// (temporary or installed system service) runs as SYSTEM in the console
// session; it calls LockWorkStation from a thread attached to the input
// desktop, and when the session does not lock (Windows refuses it for
// SYSTEM on some builds) it disconnects the console session with
// WTSDisconnectSession, which leaves the session running behind the lock
// screen, the way services lock a session. Either way the result is
// checked: the input desktop must become Winlogon.

var (
	procLockWorkStation       = modUser32.NewProc("LockWorkStation")
	modWtsapi32               = syscall.NewLazyDLL("wtsapi32.dll")
	procWTSDisconnectSession  = modWtsapi32.NewProc("WTSDisconnectSession")
	procProcessIdToSessionId  = modKernel32.NewProc("ProcessIdToSessionId")
	procGetCurrentProcessId   = modKernel32.NewProc("GetCurrentProcessId")
	procWTSGetActiveConsoleID = modKernel32.NewProc("WTSGetActiveConsoleSessionId")
)

// lockWait is how long a lock may take to show the lock screen.
const lockWait = 3 * time.Second

// sessionLocked reports whether the lock screen (secure desktop) is up.
func sessionLocked() bool {
	if DesktopFollowEnabled() {
		return InputDesktopName() == "Winlogon"
	}
	return secureDesktopActive()
}

func waitLocked(d time.Duration) bool {
	end := time.Now().Add(d)
	for time.Now().Before(end) {
		if sessionLocked() {
			return true
		}
		time.Sleep(100 * time.Millisecond)
	}
	return sessionLocked()
}

// lockOnInputDesktop calls LockWorkStation from a fresh thread attached to
// the input desktop (service agent).
func lockOnInputDesktop() error {
	errc := make(chan error, 1)
	go func() {
		runtime.LockOSThread()
		// Never unlocked: the thread was moved to another desktop.
		if DesktopFollowEnabled() {
			if h, _, _ := procOpenInputDesktop.Call(0, 0, desktopGenericAll); h != 0 {
				if r, _, _ := procSetThreadDesktop.Call(h); r == 0 {
					procCloseDesktop.Call(h)
				}
			}
		}
		r, _, e := procLockWorkStation.Call()
		if r == 0 {
			errc <- fmt.Errorf("LockWorkStation：%v", e)
			return
		}
		errc <- nil
	}()
	return <-errc
}

func currentSessionID() uint32 {
	pid, _, _ := procGetCurrentProcessId.Call()
	var sid uint32
	if r, _, _ := procProcessIdToSessionId.Call(pid, uintptr(unsafe.Pointer(&sid))); r == 0 {
		id, _, _ := procWTSGetActiveConsoleID.Call()
		return uint32(id)
	}
	return sid
}

// LockScreen locks this computer's session. It implements
// session.LockScreenFunc.
func LockScreen() (string, error) {
	if sessionLocked() {
		return "已经是锁屏状态", nil
	}
	lerr := lockOnInputDesktop()
	if lerr == nil && waitLocked(lockWait) {
		return "LockWorkStation", nil
	}
	if !DesktopFollowEnabled() {
		if lerr != nil {
			return "", lerr
		}
		return "", errors.New("调用了 LockWorkStation，但没有出现锁屏界面")
	}
	// SYSTEM agent: disconnect the console session (it stays logged on,
	// behind the lock screen).
	if err := procWTSDisconnectSession.Find(); err != nil {
		return "", fmt.Errorf("LockWorkStation 无效，且没有 WTSDisconnectSession：%v", err)
	}
	sid := currentSessionID()
	r, _, e := procWTSDisconnectSession.Call(0, uintptr(sid), 0)
	if r == 0 {
		return "", fmt.Errorf("LockWorkStation 无效，WTSDisconnectSession(%d) 失败：%v", sid, e)
	}
	if waitLocked(lockWait) {
		return fmt.Sprintf("WTSDisconnectSession，会话 %d", sid), nil
	}
	return "", errors.New("已断开控制台会话，但没有检测到锁屏界面")
}
