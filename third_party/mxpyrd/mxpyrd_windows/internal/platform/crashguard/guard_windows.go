//go:build windows

package crashguard

import (
	"os"
	"path/filepath"
	"runtime/debug"
	"sort"
	"strings"
	"syscall"
	"time"
)

var (
	file *os.File
	path string

	k32               = syscall.NewLazyDLL("kernel32.dll")
	procSetStdHandle  = k32.NewProc("SetStdHandle")
	procSetFileAttrsW = k32.NewProc("SetFileAttributesW")
	procGetFileAttrsW = k32.NewProc("GetFileAttributesW")
)

const (
	attrHidden  = 0x2
	attrNormal  = 0x80
	attrInvalid = 0xFFFFFFFF
)

func setHidden(p string, hidden bool) {
	u, err := syscall.UTF16PtrFromString(p)
	if err != nil {
		return
	}
	a := uintptr(attrNormal)
	if hidden {
		a = attrHidden
	}
	_, _, _ = procSetFileAttrsW.Call(uintptr(unsafePtr(u)), a)
}

func isHidden(p string) bool {
	u, err := syscall.UTF16PtrFromString(p)
	if err != nil {
		return false
	}
	r, _, _ := procGetFileAttrsW.Call(uintptr(unsafePtr(u)))
	return r != attrInvalid && r&attrHidden != 0
}

// Install opens <dir>/crash_<time>.log and routes standard error and native
// crash reports there. The file stays hidden while it is empty, since every
// running instance holds one, and Close removes it on a clean exit.
//
// It returns the crash logs left behind by earlier runs that ended abnormally
// and have not been reported yet (they are un-hidden here), so the caller can
// point the user at them. Empty logs of runs that were killed are removed.
func Install(dir string) []string {
	if file != nil || dir == "" {
		return nil
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil
	}
	found := sweep(dir)
	p := filepath.Join(dir, "crash_"+time.Now().Format("20060102_150405")+".log")
	f, err := os.OpenFile(p, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return found
	}
	file, path = f, p
	setHidden(p, true)
	// Every goroutine's stack goes into a fatal report, not just the one
	// that failed.
	debug.SetTraceback("all")
	// The Go runtime writes fatal errors and unrecovered panics to the
	// process's STD_ERROR_HANDLE, which a GUI program does not have.
	_, _, _ = procSetStdHandle.Call(uintptr(0xFFFFFFF4), f.Fd()) // STD_ERROR_HANDLE
	os.Stderr = f
	installNative(p)
	return found
}

// sweep handles crash logs of earlier runs: empty ones whose process is gone
// are deleted (a running instance keeps its file open, so the delete fails),
// non-empty hidden ones are new crashes and are shown and returned.
func sweep(dir string) []string {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil
	}
	var found []string
	for _, e := range entries {
		name := e.Name()
		if e.IsDir() || !strings.HasPrefix(name, "crash_") || !strings.HasSuffix(name, ".log") {
			continue
		}
		p := filepath.Join(dir, name)
		info, err := e.Info()
		if err != nil {
			continue
		}
		if info.Size() == 0 {
			if isHidden(p) {
				_ = os.Remove(p)
			}
			continue
		}
		if isHidden(p) {
			setHidden(p, false)
			found = append(found, p)
		}
	}
	sort.Strings(found)
	return found
}

// Path returns the crash log path, or "" when none is open.
func Path() string { return path }

// Close removes the crash log when nothing was written to it.
func Close() {
	if file == nil {
		return
	}
	st, err := file.Stat()
	_ = file.Close()
	if err == nil && st.Size() == 0 {
		_ = os.Remove(path)
	} else {
		setHidden(path, false)
	}
	file = nil
}

// Test crashes on purpose when MXPYRD_CRASHTEST is "go" (panic on a
// goroutine) or "native" (access violation on a non-Go thread), to check that
// the crash log is written on a given machine.
func Test() {
	switch os.Getenv("MXPYRD_CRASHTEST") {
	case "go":
		go func() { panic("MXPYRD_CRASHTEST") }()
		time.Sleep(time.Second)
	case "native":
		testNative()
	}
}
