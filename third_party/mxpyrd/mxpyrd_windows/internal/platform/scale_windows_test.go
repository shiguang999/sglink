//go:build windows

package platform

import "testing"

func TestScaleBilinear(t *testing.T) {
	// 4x1: black, white, black, white -> 2x1 averages to grey, not pure.
	src := []uint32{0xFF000000, 0xFFFFFFFF, 0xFF000000, 0xFFFFFFFF}
	dst := make([]uint32, 2)
	ScaleBilinear(dst, 2, 1, 0, 0, 2, 1, src, 4, 1)
	for i, p := range dst {
		g := p & 255
		if g < 64 || g > 192 {
			t.Fatalf("pixel %d = %08x, want grey", i, p)
		}
	}
	// 1:1 copies exactly.
	dst = make([]uint32, 4)
	ScaleBilinear(dst, 4, 1, 0, 0, 4, 1, src, 4, 1)
	for i := range src {
		if dst[i] != src[i] {
			t.Fatalf("1:1 pixel %d = %08x", i, dst[i])
		}
	}
	// flat colour stays exact when scaled.
	flat := make([]uint32, 100*50)
	for i := range flat {
		flat[i] = 0xFF336699
	}
	out := make([]uint32, 37*19)
	ScaleBilinear(out, 37, 19, 0, 0, 37, 19, flat, 100, 50)
	for i, p := range out {
		if p != 0xFF336699 {
			t.Fatalf("flat %d = %08x", i, p)
		}
	}
	// clipping does not panic.
	ScaleBilinear(out, 37, 19, -5, -5, 60, 40, flat, 100, 50)
}

func BenchmarkScaleBilinear1080(b *testing.B) {
	src := make([]uint32, 1920*1080)
	for i := range src {
		src[i] = uint32(i) * 2654435761
	}
	dst := make([]uint32, 1400*788)
	for i := 0; i < b.N; i++ {
		ScaleBilinear(dst, 1400, 788, 0, 0, 1400, 788, src, 1920, 1080)
	}
}
