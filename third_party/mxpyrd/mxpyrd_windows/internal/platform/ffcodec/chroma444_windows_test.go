//go:build windows && cgo && ffmpeg

package ffcodec

import "testing"

// TestFullChroma444 encodes one-pixel red / blue stripes, which 4:2:0
// smears into purple, with libx264 in 4:4:4 and in 4:2:0.
func TestFullChroma444(t *testing.T) {
	const w, h = 320, 240
	img := make([]byte, w*h*4)
	for y := 0; y < h; y++ {
		for x := 0; x < w; x++ {
			p := (y*w + x) * 4
			if x%2 == 0 {
				img[p+2] = 255 // red
			} else {
				img[p] = 255 // blue
			}
			img[p+3] = 255
		}
	}
	errFor := func(full bool) (float64, bool) {
		enc, err := NewEncoderFull(1, w, h, 30, 8000, SoftwareOnly, full)
		if err != nil {
			t.Fatal(err)
		}
		defer enc.Close()
		dec, err := NewDecoder(1)
		if err != nil {
			t.Fatal(err)
		}
		defer dec.Close()
		out := make([]byte, w*h*4)
		got := false
		for i := 0; i < 8 && !got; i++ {
			data, _, err := enc.Encode(img, w*4, w, h, i == 0)
			if err != nil {
				t.Fatal(err)
			}
			if len(data) == 0 {
				continue
			}
			ok, err := dec.Decode(data, out, w*4, w, h)
			if err != nil {
				t.Fatal(err)
			}
			got = ok
		}
		if !got {
			t.Fatal("no picture")
		}
		var sum float64
		for i := 0; i < w*h*4; i++ {
			if i%4 == 3 {
				continue
			}
			d := float64(out[i]) - float64(img[i])
			if d < 0 {
				d = -d
			}
			sum += d
		}
		return sum / float64(w*h*3), enc.FullChroma()
	}
	e420, f420 := errFor(false)
	e444, f444 := errFor(true)
	t.Logf("mean abs error: 4:2:0 %.1f, 4:4:4 %.1f", e420, e444)
	if f420 || !f444 {
		t.Fatalf("FullChroma: 420=%v 444=%v", f420, f444)
	}
	if e444*3 > e420 {
		t.Fatalf("4:4:4 not sharper: %.1f vs %.1f", e444, e420)
	}
}
