//go:build windows

package ui

import (
	"testing"

	"github.com/lxn/walk"
)

func TestAARoundedImage(t *testing.T) {
	bg, fg := walk.RGB(0, 0, 0), walk.RGB(255, 255, 255)
	img := aaRoundedImage(40, 40, bg, []aaShape{{x: 0, y: 0, w: 40, h: 40, r: 10, c: fg}})
	if c := img.RGBAAt(20, 20); c.R != 255 {
		t.Fatalf("centre %v", c)
	}
	if c := img.RGBAAt(0, 0); c.R != 0 {
		t.Fatalf("corner %v", c)
	}
	// Somewhere on the corner arc a pixel is partly covered.
	partial := false
	for i := 0; i < 10; i++ {
		if c := img.RGBAAt(i, 2); c.R > 0 && c.R < 255 {
			partial = true
		}
	}
	if !partial {
		t.Fatal("no anti-aliased pixel on the corner")
	}
}
