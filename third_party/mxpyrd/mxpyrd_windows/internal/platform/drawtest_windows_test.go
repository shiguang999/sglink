//go:build windows

package platform

import (
	"testing"

	"mxpyrd/internal/session"
)

func TestStretchSelfTest(t *testing.T) {
	b := &session.Bitmap{Width: 1920, Height: 1080, BGRA: make([]byte, 1920*1080*4)}
	for i := range b.BGRA {
		b.BGRA[i] = byte(i * 7)
	}
	r, ok := StretchSelfTest(0, 2204, 1240, b)
	t.Logf("ok=%v %s", ok, r)
	if r == "" {
		t.Fatal("empty report")
	}
}
