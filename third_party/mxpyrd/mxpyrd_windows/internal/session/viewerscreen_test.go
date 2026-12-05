package session

import (
	"testing"
	"time"
)

func TestViewerScreenRoundTrip(t *testing.T) {
	w, h, ok := decodeViewerScreen(encodeViewerScreen(3840, 2160))
	if !ok || w != 3840 || h != 2160 {
		t.Fatalf("got %d %d %v", w, h, ok)
	}
	if _, _, ok := decodeViewerScreen([]byte{1, 0}); ok {
		t.Fatal("short payload accepted")
	}
	if _, _, ok := decodeViewerScreen(encodeViewerScreen(0, 1080)); ok {
		t.Fatal("zero width accepted")
	}
}

func TestWaitViewerScreen(t *testing.T) {
	hs := &hostSession{stop: make(chan struct{}), viewerScreenCh: make(chan struct{}, 1)}
	start := time.Now()
	if w, h := hs.waitViewerScreen(50 * time.Millisecond); w != 0 || h != 0 {
		t.Fatalf("got %d %d without a message", w, h)
	}
	if time.Since(start) < 40*time.Millisecond {
		t.Fatal("did not wait")
	}
	go func() {
		time.Sleep(10 * time.Millisecond)
		hs.onViewerScreen(encodeViewerScreen(2560, 1440))
	}()
	if w, h := hs.waitViewerScreen(2 * time.Second); w != 2560 || h != 1440 {
		t.Fatalf("got %d %d", w, h)
	}
}
