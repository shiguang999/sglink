//go:build windows

package ui

import (
	"image"
	"image/color"
	"math"

	"github.com/lxn/walk"
)

// GDI's RoundRect has no anti-aliasing (jagged corners); the modern
// settings list is drawn into a bitmap here with smooth edges instead.

type aaShape struct {
	x, y, w, h, r float64
	c             walk.Color
}

// sdRoundRect is the signed distance from (px, py) to the rounded rect
// (negative inside).
func sdRoundRect(px, py float64, s aaShape) float64 {
	cx, cy := s.x+s.w/2, s.y+s.h/2
	qx := math.Abs(px-cx) - (s.w/2 - s.r)
	qy := math.Abs(py-cy) - (s.h/2 - s.r)
	ox, oy := math.Max(qx, 0), math.Max(qy, 0)
	return math.Hypot(ox, oy) + math.Min(math.Max(qx, qy), 0) - s.r
}

// aaRoundedImage paints shapes in order over bg, each edge pixel blended by
// its coverage.
func aaRoundedImage(w, h int, bg walk.Color, shapes []aaShape) *image.RGBA {
	img := image.NewRGBA(image.Rect(0, 0, w, h))
	br, bgc, bb := float64(bg.R()), float64(bg.G()), float64(bg.B())
	for y := 0; y < h; y++ {
		for x := 0; x < w; x++ {
			r, g, b := br, bgc, bb
			px, py := float64(x)+0.5, float64(y)+0.5
			for _, s := range shapes {
				a := 0.5 - sdRoundRect(px, py, s)
				if a <= 0 {
					continue
				}
				if a > 1 {
					a = 1
				}
				r += (float64(s.c.R()) - r) * a
				g += (float64(s.c.G()) - g) * a
				b += (float64(s.c.B()) - b) * a
			}
			img.SetRGBA(x, y, color.RGBA{uint8(r + 0.5), uint8(g + 0.5), uint8(b + 0.5), 255})
		}
	}
	return img
}
