//go:build windows

package platform

import (
	"path/filepath"
	"time"
	"unsafe"

	"github.com/lxn/win"
	"golang.org/x/sys/windows"
)

// SelfElevated reports whether this process runs with an elevated
// (administrator) token.
func SelfElevated() bool {
	return windows.GetCurrentProcessToken().IsElevated()
}

// mandatoryHighRID is SECURITY_MANDATORY_HIGH_RID (elevated processes).
const mandatoryHighRID = 0x3000

func integrityRID(tok windows.Token) (uint32, bool) {
	var n uint32
	_ = windows.GetTokenInformation(tok, windows.TokenIntegrityLevel, nil, 0, &n)
	if n == 0 {
		return 0, false
	}
	buf := make([]byte, n)
	if err := windows.GetTokenInformation(tok, windows.TokenIntegrityLevel, &buf[0], n, &n); err != nil {
		return 0, false
	}
	tml := (*windows.Tokenmandatorylabel)(unsafe.Pointer(&buf[0]))
	sid := tml.Label.Sid
	c := sid.SubAuthorityCount()
	if c == 0 {
		return 0, false
	}
	return sid.SubAuthority(uint32(c) - 1), true
}

// ForegroundBlocksInput reports whether the foreground window belongs to a
// process with a higher integrity level than ours (an administrator window
// such as Task Manager while we run as a normal user). Windows' UIPI then
// silently drops the clicks and keys SendInput injects. name is the
// foreground program's file name.
func ForegroundBlocksInput() (blocked bool, name string) {
	hwnd := win.GetForegroundWindow()
	if hwnd == 0 {
		return false, ""
	}
	var pid uint32
	win.GetWindowThreadProcessId(hwnd, &pid)
	if pid == 0 || pid == windows.GetCurrentProcessId() {
		return false, ""
	}
	own, ok := integrityRID(windows.GetCurrentProcessToken())
	if !ok {
		return false, ""
	}
	h, err := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
	if err != nil {
		// Even a protected process lets anyone query limited information,
		// so a refusal here means we cannot judge it.
		return false, ""
	}
	defer windows.CloseHandle(h)
	buf := make([]uint16, windows.MAX_PATH)
	size := uint32(len(buf))
	if windows.QueryFullProcessImageName(h, 0, &buf[0], &size) == nil {
		name = filepath.Base(windows.UTF16ToString(buf[:size]))
	}
	var tok windows.Token
	if err := windows.OpenProcessToken(h, windows.TOKEN_QUERY, &tok); err != nil {
		// A medium-integrity process is denied the token of an elevated
		// one; that denial is itself the answer.
		return own < mandatoryHighRID, name
	}
	defer tok.Close()
	other, ok := integrityRID(tok)
	if !ok {
		return false, name
	}
	return other > own, name
}

// WaitProcessExit waits up to timeout for process pid to exit.
func WaitProcessExit(pid int, timeout time.Duration) {
	h, err := windows.OpenProcess(windows.SYNCHRONIZE, false, uint32(pid))
	if err != nil {
		return
	}
	defer windows.CloseHandle(h)
	_, _ = windows.WaitForSingleObject(h, uint32(timeout/time.Millisecond))
}
