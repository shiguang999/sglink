//go:build windows && cgo && ffmpeg

package ffcodec

import (
	"math"
	"os"
	"path/filepath"
	"testing"
)

// TestRecorderH264 records libx264 packets plus a tone; REC_OUT keeps the
// file for an outside ffprobe check.
func TestRecorderH264(t *testing.T) {
	const w, h = 320, 240
	enc, err := NewEncoder(1, w, h, 30, 2000, SoftwareOnly)
	if err != nil {
		t.Fatal(err)
	}
	defer enc.Close()
	dir := os.Getenv("REC_OUT")
	if dir == "" {
		dir = t.TempDir()
	}
	path := filepath.Join(dir, "录屏测试_h264.mp4")
	img := make([]byte, w*h*4)
	var rec *Recorder
	pcm := make([]float32, 960*2)
	phase := 0.0
	for i := 0; i < 90; i++ {
		for p := 0; p < w*h; p++ {
			x := p % w
			img[p*4] = byte(x + i*4)
			img[p*4+1] = byte(p / w * 2)
			img[p*4+2] = byte(i * 3)
			img[p*4+3] = 255
		}
		data, key, err := enc.Encode(img, w*4, w, h, i == 0)
		if err != nil {
			t.Fatal(err)
		}
		ms := int64(i) * 33
		if len(data) > 0 {
			if rec == nil {
				if !key {
					t.Fatal("first packet not key")
				}
				if len(Extradata(1, data)) == 0 {
					t.Fatal("no extradata")
				}
				rec, err = NewRecorder(path, 1, w, h, data, true)
				if err != nil {
					t.Fatal(err)
				}
			}
			if err := rec.Video(data, ms, key); err != nil {
				t.Fatal(err)
			}
		}
		// 20 ms of 440 Hz every ~33 ms is too little: feed by clock.
		for a := int64(i) * 33; a < int64(i+1)*33; a += 20 {
			for s := 0; s < 960; s++ {
				v := float32(0.3 * math.Sin(phase))
				phase += 2 * math.Pi * 440 / 48000
				pcm[2*s], pcm[2*s+1] = v, v
			}
			if rec != nil && a >= 1000 { // sound starts 1 s in
				rec.Audio(pcm, 960, a)
			}
		}
	}
	if err := rec.Close(); err != nil {
		t.Fatal(err)
	}
	fi, err := os.Stat(path)
	if err != nil || fi.Size() < 1000 {
		t.Fatalf("file: %v %v", fi, err)
	}
	t.Logf("%s: %d bytes", path, fi.Size())
}

// TestRecorderAV1 remuxes the libaom test stream.
func TestRecorderAV1(t *testing.T) {
	frames := readIVF(t, "testdata/av1_320x240.ivf")
	dir := os.Getenv("REC_OUT")
	if dir == "" {
		dir = t.TempDir()
	}
	path := filepath.Join(dir, "rec_av1.mp4")
	rec, err := NewRecorder(path, 3, 320, 240, frames[0], false)
	if err != nil {
		t.Fatal(err)
	}
	for i, f := range frames {
		if err := rec.Video(f, int64(i)*40, i == 0); err != nil {
			t.Fatal(err)
		}
	}
	if err := rec.Close(); err != nil {
		t.Fatal(err)
	}
	fi, _ := os.Stat(path)
	t.Logf("%s: %d bytes", path, fi.Size())
}

func readIVF(t *testing.T, name string) [][]byte {
	ivf, err := os.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	var out [][]byte
	hdr := int(ivf[6]) | int(ivf[7])<<8
	for p := hdr; p+12 <= len(ivf); {
		n := int(ivf[p]) | int(ivf[p+1])<<8 | int(ivf[p+2])<<16 | int(ivf[p+3])<<24
		out = append(out, ivf[p+12:p+12+n])
		p += 12 + n
	}
	return out
}
