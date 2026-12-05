package mxpyrdcore

import (
	"fmt"
	"sync"
	"testing"
	"time"

	"mxpyrd/internal/session"
)

type fakeHL struct {
	mu     sync.Mutex
	states []string
	ptr    []string
	enc    int
}

func (f *fakeHL) OnHostState(st int, m string) {
	f.mu.Lock()
	f.states = append(f.states, fmt.Sprintf("%d:%s", st, m))
	f.mu.Unlock()
}
func (f *fakeHL) OnHostID(string)                   {}
func (f *fakeHL) OnHostClient(string, bool)         {}
func (f *fakeHL) OnHostLog(m string)                {}
func (f *fakeHL) OnWheel(int)                       {}
func (f *fakeHL) OnKey(int, bool)                   {}
func (f *fakeHL) OnReleaseAll()                     {}
func (f *fakeHL) EncoderOpen(w, h, fps, k int) bool { return false }
func (f *fakeHL) EncodeFrame([]byte, bool) []byte   { return nil }
func (f *fakeHL) EncoderBitrate(int)                {}
func (f *fakeHL) EncoderClose()                     {}
func (f *fakeHL) OnPointer(a, b, x, y int) {
	f.mu.Lock()
	f.ptr = append(f.ptr, fmt.Sprintf("%d/%d@%d,%d", a, b, x, y))
	f.mu.Unlock()
}
func (f *fakeHL) running() bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, s := range f.states {
		if s[0] == '2' {
			return true
		}
	}
	return false
}

func frame(w, h int, c byte) []byte {
	b := make([]byte, w*h*4)
	for i := range b {
		b[i] = c
	}
	return b
}

func TestHostServiceJPEG(t *testing.T) {
	hl := &fakeHL{}
	s := NewHostService(hl)
	s.SetScreenSize(720, 1600)
	s.PushFrame(360, 800, 360*4, frame(360, 800, 80))
	o := NewHostOptions()
	o.Password = "secret12"
	o.LANPort = 39527
	o.Codec = "jpeg"
	s.Start(o)
	for i := 0; i < 50 && !hl.running(); i++ {
		time.Sleep(50 * time.Millisecond)
	}
	if !hl.running() {
		t.Fatalf("not running: %v", hl.states)
	}
	defer s.Stop()

	var mu sync.Mutex
	frames := 0
	var info session.ScreenInfo
	c, err := session.Dial("127.0.0.1:39527", "secret12", session.ClientOptions{
		OnFrame:      func(b *session.Bitmap, d []session.DirtyRect) { mu.Lock(); frames++; mu.Unlock() },
		OnScreenInfo: func(i session.ScreenInfo) { mu.Lock(); info = i; mu.Unlock() },
		Codec:        "jpeg",
	})
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	c.Start()
	time.Sleep(500 * time.Millisecond)
	s.PushFrame(360, 800, 360*4, frame(360, 800, 200))
	time.Sleep(500 * time.Millisecond)
	c.SendMouseButton(0, true, 32768, 16384)
	c.SendMouseButton(0, false, 32768, 16384)
	time.Sleep(300 * time.Millisecond)
	mu.Lock()
	defer mu.Unlock()
	if frames < 2 {
		t.Fatalf("frames %d", frames)
	}
	if info.Width != 720 || info.Height != 1600 {
		t.Fatalf("screen info %+v", info)
	}
	hl.mu.Lock()
	defer hl.mu.Unlock()
	t.Logf("frames=%d ptr=%v", frames, hl.ptr)
	if len(hl.ptr) < 2 {
		t.Fatalf("pointer events %v", hl.ptr)
	}
}

func TestI420(t *testing.T) {
	img := &session.Image{Width: 4, Height: 2, Stride: 16, BGRA: frame(4, 2, 255)}
	buf := make([]byte, 12)
	bgraToI420(img, 4, 2, 4, 2, buf)
	if buf[0] != 235 || buf[8] != 128 || buf[10] != 128 {
		t.Fatalf("%v", buf)
	}
	if !hasIDR([]byte{0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65}) || hasIDR([]byte{0, 0, 1, 0x41}) {
		t.Fatal("idr")
	}
}

type h264HL struct {
	fakeHL
	opened, encoded int
}

func (f *h264HL) EncoderOpen(w, h, fps, k int) bool {
	f.mu.Lock()
	f.opened++
	f.mu.Unlock()
	return w%16 == 0 && h%16 == 0
}
func (f *h264HL) EncodeFrame(b []byte, key bool) []byte {
	f.mu.Lock()
	f.encoded++
	f.mu.Unlock()
	return []byte{0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 1, 0, 0, 0, 1, 0x65, 0x88}
}

type countDec struct {
	n  *int
	mu *sync.Mutex
}

func (d countDec) Decode(data []byte, dst *session.Bitmap) (bool, error) {
	d.mu.Lock()
	*d.n++
	d.mu.Unlock()
	return true, nil
}
func (d countDec) Name() string   { return "count" }
func (d countDec) Hardware() bool { return false }
func (d countDec) Close()         {}

type countDecF struct{ d countDec }

func (f countDecF) DecoderCaps() uint8 { return session.CodecCapH264 }
func (f countDecF) NewDecoder(c byte, w, h int) (session.VideoDecoder, error) {
	return f.d, nil
}

func TestHostServiceH264(t *testing.T) {
	hl := &h264HL{}
	s := NewHostService(hl)
	s.SetScreenSize(720, 1600)
	s.PushFrame(362, 802, 362*4, frame(362, 802, 80))
	o := NewHostOptions()
	o.Password = "secret12"
	o.LANPort = 39528
	s.Start(o)
	for i := 0; i < 50 && !hl.running(); i++ {
		time.Sleep(50 * time.Millisecond)
	}
	defer s.Stop()
	var mu sync.Mutex
	n := 0
	c, err := session.Dial("127.0.0.1:39528", "secret12", session.ClientOptions{
		Video: countDecF{countDec{&n, &mu}},
		NoUDP: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	c.Start()
	time.Sleep(800 * time.Millisecond)
	s.PushFrame(362, 802, 362*4, frame(362, 802, 200))
	time.Sleep(3 * time.Second)
	mu.Lock()
	defer mu.Unlock()
	hl.mu.Lock()
	defer hl.mu.Unlock()
	t.Logf("opened=%d encoded=%d decoded=%d", hl.opened, hl.encoded, n)
	if hl.opened == 0 || n < 2 || hl.encoded < 2 {
		t.Fatal("no H.264")
	}
}
