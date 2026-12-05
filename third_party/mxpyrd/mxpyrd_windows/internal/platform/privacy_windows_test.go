//go:build windows

package platform

import (
	"os"
	"testing"
	"time"

	"github.com/lxn/win"
)

func enablePrivacyForTest(t *testing.T, block bool) *PrivacyScreen {
	t.Helper()
	os.Setenv("MXPYRD_PRIVACY_FORCE", "1")
	t.Cleanup(func() { os.Unsetenv("MXPYRD_PRIVACY_FORCE") })
	if os.Getenv("MXPYRD_PRIVACY_TEST") == "1" {
		t.Log("MXPYRD_PRIVACY_TEST=1: capture exclusion skipped (wine)")
	}
	p := NewPrivacyScreen(t.Logf)
	if err := p.Enable(block); err != nil {
		major, minor, build := WindowsVersion()
		t.Skipf("Windows %d.%d.%d: %v (WDA_EXCLUDEFROMCAPTURE needs real Windows 10 2004+)", major, minor, build, err)
	}
	t.Cleanup(p.Disable)
	return p
}

func TestPrivacyWindowsLifecycle(t *testing.T) {
	fg := win.GetForegroundWindow()
	t0 := time.Now()
	p := enablePrivacyForTest(t, false)
	t.Logf("Enable took %v", time.Since(t0))
	if got := win.GetForegroundWindow(); got != fg {
		t.Errorf("privacy window took the foreground: %v -> %v", fg, got)
	}
	mons := enumerateMonitorsGDI()
	if m := p.Markers(); len(m) != 2*len(mons) {
		t.Fatalf("markers %d for %d monitors", len(m), len(mons))
	}
	if !p.Alive() {
		t.Fatal("not alive after Enable")
	}
	if err := p.Enable(true); err != nil {
		t.Fatalf("block input: %v", err)
	}
	if !privBlocking.Load() {
		t.Fatal("hooks not active")
	}
	if err := p.Enable(false); err != nil || privBlocking.Load() {
		t.Fatalf("unblock: %v blocking=%v", err, privBlocking.Load())
	}
	t0 = time.Now()
	p.Disable()
	t.Logf("Disable took %v", time.Since(t0))
	if p.Alive() || p.Markers() != nil {
		t.Fatal("still alive after Disable")
	}
	p.Disable() // twice is fine
}

func TestPrivacyHeartbeatTimeout(t *testing.T) {
	p := enablePrivacyForTest(t, true)
	time.Sleep(privacyAliveTimeout + 1500*time.Millisecond)
	if p.Alive() {
		t.Fatal("windows still up without heartbeat")
	}
	if privBlocking.Load() {
		t.Fatal("input still blocked after the windows went away")
	}
	// A new Enable starts over.
	if err := p.Enable(false); err != nil {
		t.Fatalf("re-enable: %v", err)
	}
	if !p.Alive() {
		t.Fatal("not alive after re-enable")
	}
}

// TestPrivacyHold keeps the windows up for a screenshot (MXPYRD_PRIVACY_HOLD=seconds).
func TestPrivacyHold(t *testing.T) {
	d, _ := time.ParseDuration(os.Getenv("MXPYRD_PRIVACY_HOLD"))
	if d <= 0 {
		t.Skip("MXPYRD_PRIVACY_HOLD not set")
	}
	p := enablePrivacyForTest(t, os.Getenv("MXPYRD_PRIVACY_BLOCK") == "1")
	end := time.Now().Add(d)
	for time.Now().Before(end) {
		p.Alive()
		time.Sleep(500 * time.Millisecond)
	}
}

func TestPrivacySupportedVersion(t *testing.T) {
	if os.Getenv("MXPYRD_PRIVACY_TEST") == "1" {
		t.Skip("test mode")
	}
	os.Unsetenv("MXPYRD_PRIVACY_FORCE")
	ok, why := NewPrivacyScreen(nil).Supported()
	major, minor, build := WindowsVersion()
	t.Logf("Windows %d.%d.%d: supported=%v %s", major, minor, build, ok, why)
	if want := major > 10 || (major == 10 && build >= privacyMinBuild); ok != want {
		t.Fatalf("supported=%v want %v", ok, want)
	}
	if !ok && why == "" {
		t.Fatal("no reason given")
	}
}

func TestParsePrivacyExitKey(t *testing.T) {
	for _, c := range []struct {
		in, text string
		vk, mods uint32
		bad      bool
	}{
		{in: "Ctrl+Alt+Shift+P", text: "Ctrl+Alt+Shift+P", vk: 'P', mods: modCtrl | modAlt | modShift},
		{in: "shift + ctrl + f9", text: "Ctrl+Shift+F9", vk: 0x78, mods: modCtrl | modShift},
		{in: "Win+Alt+0", text: "Alt+Win+0", vk: '0', mods: modAlt | modWin},
		{in: "Ctrl+P", bad: true},
		{in: "Ctrl+Alt", bad: true},
		{in: "Ctrl+Alt+P+Q", bad: true},
		{in: "Ctrl+Alt+F13", bad: true},
		{in: "Ctrl++P", bad: true},
	} {
		vk, mods, text, err := ParsePrivacyExitKey(c.in)
		if c.bad {
			if err == nil {
				t.Errorf("%q accepted", c.in)
			}
			continue
		}
		if err != nil || vk != c.vk || mods != c.mods || text != c.text {
			t.Errorf("%q: %x %x %q %v", c.in, vk, mods, text, err)
		}
	}
}

// TestPrivacyExitKeyInteractive: with MXPYRD_PRIVACY_XKEY=1 a helper presses
// the exit key (xdotool under wine, physical keys) while local input is
// blocked; the windows must go away and report a local exit.
func TestPrivacyExitKeyInteractive(t *testing.T) {
	if os.Getenv("MXPYRD_PRIVACY_XKEY") != "1" {
		t.Skip("MXPYRD_PRIVACY_XKEY not set")
	}
	p := enablePrivacyForTest(t, true)
	end := time.Now().Add(15 * time.Second)
	for time.Now().Before(end) {
		if !p.Alive() {
			if !p.LocalExit() {
				t.Fatal("windows gone but not by the exit key")
			}
			if privBlocking.Load() {
				t.Fatal("input still blocked after the exit key")
			}
			t.Logf("exit key %s worked", p.ExitKeyText())
			return
		}
		time.Sleep(200 * time.Millisecond)
	}
	t.Fatal("exit key not seen")
}
