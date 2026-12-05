//go:build windows

package platform

import (
	"runtime"
	"sync"
	"sync/atomic"
	"syscall"
	"unsafe"
)

// Desktop following.
//
// Windows keeps the lock screen, the UAC prompt and the Ctrl+Alt+Del screen on
// a separate "Winlogon" desktop that only SYSTEM may open. A normal user
// process captures and injects into WinSta0\Default only, which is why those
// screens show up black. When the host runs as the service agent (SYSTEM,
// launched into the console session), EnableDesktopFollow makes the capture
// and input paths run on dedicated OS threads that switch to whatever desktop
// currently receives input before every operation.

var (
	procOpenInputDesktop          = modUser32.NewProc("OpenInputDesktop")
	procSetThreadDesktop          = modUser32.NewProc("SetThreadDesktop")
	procCloseDesktop              = modUser32.NewProc("CloseDesktop")
	procGetUserObjectInformationW = modUser32.NewProc("GetUserObjectInformationW")
	procGetThreadDesktop          = modUser32.NewProc("GetThreadDesktop")
	procGetCurrentThreadID        = modKernel32.NewProc("GetCurrentThreadId")
)

const (
	uoiName           = 2
	desktopGenericAll = 0x10000000
)

var followDesktop atomic.Bool

// EnableDesktopFollow turns on desktop following for capture sources and input
// sinks created afterwards. It only helps a process running as SYSTEM in the
// interactive session; for anyone else OpenInputDesktop fails on the secure
// desktop and the behaviour stays as before.
func EnableDesktopFollow() { followDesktop.Store(true) }

// DesktopFollowEnabled reports whether EnableDesktopFollow was called.
func DesktopFollowEnabled() bool { return followDesktop.Load() }

// deskThread runs functions on one locked OS thread that is kept attached to
// the current input desktop. SetThreadDesktop only works on a thread without
// windows or hooks, which is why capture and input get threads of their own.
type deskThread struct {
	ch       chan func()
	quit     chan struct{}
	once     sync.Once
	current  string
	ownsOld  bool // the attached desktop handle was opened by us
	onSwitch func(name string)
	// onFail reports (once per desktop name) that the thread could not be
	// attached, which leaves capture on the old desktop. v1.19.1: logged so
	// a black / frozen lock screen in service mode can be diagnosed.
	onFail     func(name string)
	failedName string
}

func newDeskThread(queue int, onSwitch func(name string)) *deskThread {
	t := &deskThread{ch: make(chan func(), queue), quit: make(chan struct{}), onSwitch: onSwitch}
	started := make(chan struct{})
	go func() {
		runtime.LockOSThread()
		// The thread is never unlocked: it may sit on the Winlogon desktop,
		// and handing it back to the scheduler would leak that to other code.
		t.current = threadDesktopName()
		close(started)
		for {
			select {
			case f := <-t.ch:
				t.sync()
				f()
			case <-t.quit:
				return
			}
		}
	}()
	<-started
	return t
}

// sync attaches the thread to the input desktop if it changed.
func (t *deskThread) sync() {
	h, _, _ := procOpenInputDesktop.Call(0, 0, desktopGenericAll)
	if h == 0 {
		return
	}
	name := desktopName(h)
	if name == "" || name == t.current {
		procCloseDesktop.Call(h)
		return
	}
	old, _, _ := procGetThreadDesktop.Call(threadID())
	if r, _, e := procSetThreadDesktop.Call(h); r == 0 {
		procCloseDesktop.Call(h)
		if name != t.failedName {
			t.failedName = name
			if t.onFail != nil {
				t.onFail(name + "（SetThreadDesktop 失败：" + e.Error() + "）")
			}
		}
		return
	}
	t.failedName = ""
	// Desktop handles from GetThreadDesktop must not be closed; only close
	// the ones we opened ourselves (every switch after the first).
	if t.current != "" && old != 0 && t.ownsOld {
		procCloseDesktop.Call(old)
	}
	t.ownsOld = true
	t.current = name
	if t.onSwitch != nil {
		t.onSwitch(name)
	}
}

// do runs f on the thread and waits for it.
func (t *deskThread) do(f func()) {
	done := make(chan struct{})
	select {
	case t.ch <- func() { f(); close(done) }:
	case <-t.quit:
		return
	}
	select {
	case <-done:
	case <-t.quit:
	}
}

// post queues f without waiting. Order between posts is kept.
func (t *deskThread) post(f func()) {
	select {
	case t.ch <- f:
	case <-t.quit:
	}
}

func (t *deskThread) stop() {
	t.once.Do(func() { close(t.quit) })
}

func threadID() uintptr {
	id, _, _ := procGetCurrentThreadID.Call()
	return id
}

func threadDesktopName() string {
	h, _, _ := procGetThreadDesktop.Call(threadID())
	if h == 0 {
		return ""
	}
	return desktopName(h)
}

func desktopName(h uintptr) string {
	var buf [128]uint16
	var need uint32
	r, _, _ := procGetUserObjectInformationW.Call(h, uoiName, uintptr(unsafe.Pointer(&buf[0])), uintptr(len(buf)*2), uintptr(unsafe.Pointer(&need)))
	if r == 0 {
		return ""
	}
	return syscall.UTF16ToString(buf[:])
}

// InputDesktopName returns the name of the desktop that currently receives
// input ("Default", "Winlogon", "Screen-saver"), or "" when the caller may not
// open it (any non-SYSTEM process while the secure desktop is up).
func InputDesktopName() string {
	h, _, _ := procOpenInputDesktop.Call(0, 0, desktopGenericAll)
	if h == 0 {
		return ""
	}
	defer procCloseDesktop.Call(h)
	return desktopName(h)
}
