//go:build windows

package platform

import (
	"testing"
	"time"

	"mxpyrd/internal/session"
)

func TestScreenStateFor(t *testing.T) {
	cases := []struct {
		follow, secure bool
		display, mons  int
		want           session.ScreenState
	}{
		{false, false, 1, -1, session.ScreenNormal},
		{false, false, -1, -1, session.ScreenNormal}, // unknown display state (Win7, wine)
		{false, true, 1, -1, session.ScreenLocked},   // user process on the secure desktop
		{true, true, 1, -1, session.ScreenNormal},    // service agent sees the lock screen
		{false, false, 0, -1, session.ScreenDisplayOff},
		{true, false, 0, -1, session.ScreenDisplayOff},
		{false, false, 1, 0, session.ScreenDisplayOff}, // no active output
		{false, true, 0, -1, session.ScreenLocked},     // locked wins: the service is the fix
	}
	for i, c := range cases {
		if got := screenStateFor(c.follow, c.secure, c.display, c.mons); got != c.want {
			t.Errorf("case %d: got %d want %d", i, got, c.want)
		}
	}
}

func TestTransientCreateErrors(t *testing.T) {
	for _, m := range []string{"access denied (secure desktop is active)", "display output not found"} {
		if !isTransientCreateError(m) {
			t.Errorf("%q should be transient", m)
		}
	}
	for _, m := range []string{"Desktop Duplication requires Windows 8 or later", "D3D11CreateDevice failed", "another application is already duplicating this output"} {
		if isTransientCreateError(m) {
			t.Errorf("%q should not be transient", m)
		}
	}
}

// silentDXGI is a duplicator that never delivers its first frame, which is
// what Desktop Duplication does while the display is off.
type silentDXGI struct{ since time.Time }

func (s *silentDXGI) handlesMonitor(int) bool { return true }
func (s *silentDXGI) captureDirty(int, int) (*session.Image, []session.DirtyRect, bool, error) {
	return nil, nil, true, nil
}
func (s *silentDXGI) firstPending() time.Duration { return time.Since(s.since) }
func (s *silentDXGI) Monitors() []session.Monitor { return nil }
func (s *silentDXGI) Close()                      {}

func TestSilentDXGIFallsBackToGDI(t *testing.T) {
	c, err := newGDIcapturer()
	if err != nil {
		t.Skip("no screen DC:", err)
	}
	defer c.Close()
	s := &silentDXGI{since: time.Now()}
	c.dxgi = s
	// Fresh duplicator: an idle tick is fine.
	img, _, native, err := c.CaptureDirty(0, -1)
	if err != nil || img != nil || !native {
		t.Fatalf("fresh duplicator: img=%v native=%v err=%v", img != nil, native, err)
	}
	// Silent for longer than dxgiFirstFrameWait: the frame comes from GDI.
	s.since = time.Now().Add(-time.Second)
	img, _, native, err = c.CaptureDirty(0, -1)
	if err != nil || img == nil || native {
		t.Fatalf("silent duplicator: img=%v native=%v err=%v", img != nil, native, err)
	}
	if c.lastPath != "GDI BitBlt（DXGI 无首帧）" {
		t.Fatalf("path %q", c.lastPath)
	}
}

func TestFakeLockedFailsGDI(t *testing.T) {
	c, err := newGDIcapturer()
	if err != nil {
		t.Skip("no screen DC:", err)
	}
	defer c.Close()
	SetFakeLocked(true)
	defer SetFakeLocked(false)
	if _, err := c.Capture(0, -1); err == nil {
		t.Fatal("capture should fail on the (fake) secure desktop")
	}
	if st := c.ScreenState(); st != session.ScreenLocked {
		t.Fatalf("state %d", st)
	}
}
