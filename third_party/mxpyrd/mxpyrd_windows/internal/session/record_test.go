package session

import (
	"sync"
	"testing"
	"time"
)

type fakeRec struct {
	mu     sync.Mutex
	frames int
	keys   int
	first  bool // first frame was a key
}

func (f *fakeRec) Video(codec byte, key bool, w, h int, data []byte) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.frames == 0 {
		f.first = key
	}
	f.frames++
	if key {
		f.keys++
	}
}
func (f *fakeRec) Audio(pcm []float32, frames int) {}

// Starting a recording asks for a keyframe, so the file opens with one, and
// the shown frames reach the recorder.
func TestRecorderGetsShownFrames(t *testing.T) {
	src := &fakeSource{img: testImage(320, 240)}
	hv := &fakeVideo{encCaps: CodecCapH264}
	vv := &fakeVideo{decCaps: CodecCapH264}
	r := startVideoSession(t, src, hv, vv, "auto", "auto")
	paintCorner(src, 30)
	waitPixel(t, r, 30)
	rec := &fakeRec{}
	r.client.SetRecorder(rec)
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		rec.mu.Lock()
		k := rec.keys
		rec.mu.Unlock()
		if k > 0 {
			break
		}
		time.Sleep(20 * time.Millisecond)
	}
	paintCorner(src, 40)
	waitPixel(t, r, 40)
	r.client.SetRecorder(nil)
	rec.mu.Lock()
	defer rec.mu.Unlock()
	if rec.keys == 0 || rec.frames < 2 {
		t.Fatalf("frames %d keys %d", rec.frames, rec.keys)
	}
}
