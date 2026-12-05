//go:build windows && cgo && ffmpeg

package ffcodec

import (
	"compress/gzip"
	"encoding/binary"
	"io"
	"math"
	"os"
	"testing"
)

// TestAV1Decode decodes a short AV1 stream (libaom, 320x240, IVF) with dav1d
// and compares the first picture with the source.
func TestAV1Decode(t *testing.T) {
	if !HasAV1Decoder() {
		t.Fatal("no dav1d in this build")
	}
	ivf, err := os.ReadFile("testdata/av1_320x240.ivf")
	if err != nil {
		t.Fatal(err)
	}
	f, err := os.Open("testdata/av1_320x240_f0.bgra.gz")
	if err != nil {
		t.Fatal(err)
	}
	zr, err := gzip.NewReader(f)
	if err != nil {
		t.Fatal(err)
	}
	ref, err := io.ReadAll(zr)
	f.Close()
	if err != nil {
		t.Fatal(err)
	}
	const w, h = 320, 240
	dec, err := NewDecoder(3)
	if err != nil {
		t.Fatal(err)
	}
	defer dec.Close()
	t.Logf("decoder %s", dec.Name())
	out := make([]byte, w*h*4)
	frames, pics := 0, 0
	first := true
	hdr := int(binary.LittleEndian.Uint16(ivf[6:]))
	for p := hdr; p+12 <= len(ivf); {
		n := int(binary.LittleEndian.Uint32(ivf[p:]))
		data := ivf[p+12 : p+12+n]
		p += 12 + n
		frames++
		got, err := dec.Decode(data, out, w*4, w, h)
		if err != nil {
			t.Fatalf("frame %d: %v", frames, err)
		}
		if !got {
			t.Fatalf("frame %d: no picture (decoder holds frames back)", frames)
		}
		pics++
		if first {
			first = false
			var se float64
			for i := 0; i < w*h*4; i++ {
				if i%4 == 3 {
					continue
				}
				d := float64(out[i]) - float64(ref[i])
				se += d * d
			}
			psnr := 10 * math.Log10(255*255/(se/float64(w*h*3)))
			t.Logf("first picture PSNR %.1f dB", psnr)
			if psnr < 25 {
				t.Fatalf("PSNR %.1f dB", psnr)
			}
		}
	}
	if frames != 10 || pics != 10 {
		t.Fatalf("frames %d pictures %d", frames, pics)
	}
}
