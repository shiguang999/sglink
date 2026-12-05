//go:build windows && cgo && ffmpeg

package ffcodec

import (
	"math"
	"testing"
)

// rfiScene draws frame i of a moving test picture (bars, a moving box and
// fine detail) as BGRA.
func rfiScene(w, h, i int) []byte {
	b := make([]byte, w*h*4)
	for y := 0; y < h; y++ {
		for x := 0; x < w; x++ {
			o := (y*w + x) * 4
			v := byte((x*3 + y + i*4) & 0xff)
			if (x/8+y/8)%2 == 0 {
				v ^= 0x40
			}
			b[o], b[o+1], b[o+2], b[o+3] = v, byte(x+i*2), byte(y*2-i), 255
			bx, by := (i*7)%(w-64), (i*3)%(h-64)
			if x >= bx && x < bx+64 && y >= by && y < by+64 {
				b[o], b[o+1], b[o+2] = 250, 30, byte(i*9)
			}
		}
	}
	return b
}

func rfiPSNR(a, b []byte) float64 {
	var se float64
	n := 0
	for i := 0; i < len(a); i += 4 {
		for c := 0; c < 3; c++ {
			d := float64(a[i+c]) - float64(b[i+c])
			se += d * d
			n++
		}
	}
	if se == 0 {
		return 99
	}
	return 10 * math.Log10(255*255/(se/float64(n)))
}

type rfiResult struct {
	minAfter  float64 // lowest PSNR of the frames shown after the loss
	minBefore float64 // lowest PSNR before the loss
	recovery  int     // size of the first frame after the invalidation
	recShown  bool    // the decoder output the recovery frame at once
	key       bool    // whether that frame came out as a keyframe
	avgP      int     // average size of ordinary frames
	keySize   int
	allOutput bool // every decoded input produced a picture at once
}

// runRFI encodes 40 frames, loses frames lost..lost+2 on the way to the
// decoder; the viewer's report reaches the encoder three frames later
// (those are decoded but not shown). invalidate=false models the old
// behaviour without a keyframe (to show the loss is real).
func runRFI(t *testing.T, invalidate bool, lost int) rfiResult {
	const w, h = 640, 360
	enc, err := NewEncoder(1, w, h, 30, 3000, SoftwareOnly)
	if err != nil {
		t.Skip("libx264 unavailable:", err)
	}
	defer enc.Close()
	if !enc.CanInvalidate() {
		t.Fatal("libx264 should support reference frame invalidation")
	}
	dec, err := NewDecoder(1)
	if err != nil {
		t.Fatal(err)
	}
	defer dec.Close()
	out := make([]byte, w*h*4)
	seqs := map[int]int64{}
	res := rfiResult{minAfter: 99, minBefore: 99, allOutput: true}
	var pTotal, pN int
	for i := 0; i < 40; i++ {
		rec := lost + 6
		if invalidate && i == rec {
			if !enc.InvalidateFrom(seqs[lost]) {
				t.Fatal("InvalidateFrom failed")
			}
		}
		src := rfiScene(w, h, i)
		data, key, err := enc.Encode(src, w*4, w, h, false)
		if err != nil || len(data) == 0 {
			t.Fatalf("frame %d: %v (%d bytes)", i, err, len(data))
		}
		seqs[i] = enc.LastSeq()
		if i == 0 {
			res.keySize = len(data)
		} else if i != rec {
			pTotal += len(data)
			pN++
		}
		if i == rec {
			res.recovery, res.key = len(data), key
		}
		if i >= lost && i <= lost+2 {
			continue // lost
		}
		got, err := dec.Decode(data, out, w*4, w, h)
		if err != nil {
			t.Logf("frame %d decode: %v", i, err)
			continue
		}
		if !got {
			if i >= rec {
				res.allOutput = false
			}
			continue
		}
		if i == rec {
			res.recShown = true
		}
		p := rfiPSNR(src, out)
		if i >= rec && p < res.minAfter {
			res.minAfter = p
		}
		if i < lost && p < res.minBefore {
			res.minBefore = p
		}
	}
	res.avgP = pTotal / pN
	return res
}

func TestReferenceFrameInvalidationX264(t *testing.T) {
	// Frames 5..7 lost: frame_num does not wrap inside the gap.
	with := runRFI(t, true, 5)
	without := runRFI(t, false, 5)
	t.Logf("before the loss: min PSNR %.1f dB", with.minBefore)
	t.Logf("with RFI: min PSNR after recovery %.1f dB, recovery frame %d bytes (key=%v), average P %d bytes, keyframe %d bytes, shown at once %v",
		with.minAfter, with.recovery, with.key, with.avgP, with.keySize, with.allOutput)
	t.Logf("without RFI: min PSNR after the loss %.1f dB", without.minAfter)
	if with.key {
		t.Fatal("recovery frame should not be a keyframe")
	}
	if with.minAfter < with.minBefore-3 {
		t.Fatalf("picture not clean after recovery: %.1f dB", with.minAfter)
	}
	if without.minAfter >= with.minAfter-3 {
		t.Fatalf("test does not show the loss: %.1f vs %.1f dB", without.minAfter, with.minAfter)
	}
	if !with.recShown || !with.allOutput {
		t.Fatal("decoder delayed output (DPB size must not add latency)")
	}
	// Frames 15..17 lost: the gap crosses x264's frame_num wrap (16), and
	// FFmpeg's gap concealment then gets the picture order wrong and holds
	// the pictures back. The viewer sees the recovery frame produce no
	// picture and asks for a keyframe (client_video.go); this test pins
	// that behaviour so a fixed FFmpeg shows up here.
	wrap := runRFI(t, true, 15)
	t.Logf("gap across the frame_num wrap: recovery frame shown %v", wrap.recShown)
	if wrap.recShown {
		t.Log("FFmpeg now shows the recovery frame across the wrap; the keyframe fallback is no longer needed there")
	}
}
