package ui

import (
	"image"
	"image/color"
	"math"

	"github.com/lxn/walk"
	"github.com/lxn/win"
)

// v1.30: the eye button that shows / hides a password, drawn in code so it
// looks the same on Windows 7 to 11 (no emoji or icon font needed).

// eyeImage draws an eye of px pixels; slashed is the "hide" form shown while
// the password is visible.
func eyeImage(px int, slashed bool, c color.NRGBA) *image.NRGBA {
	if px < 12 {
		px = 12
	}
	const ss = 4 // supersampling for smooth edges
	img := image.NewNRGBA(image.Rect(0, 0, px, px))
	t := 2.4 / float64(px) * 2 // stroke width in [-1,1] units (about 1.2 px)
	if t < 0.14 {
		t = 0.14
	}
	slashA, slashB := [2]float64{-0.8, -0.8}, [2]float64{0.8, 0.8}
	for y := 0; y < px; y++ {
		for x := 0; x < px; x++ {
			hit := 0
			for sy := 0; sy < ss; sy++ {
				for sx := 0; sx < ss; sx++ {
					u := (float64(x)+(float64(sx)+0.5)/ss)/float64(px)*2 - 1
					v := (float64(y)+(float64(sy)+0.5)/ss)/float64(px)*2 - 1
					if eyeCovers(u, v, t, slashed, slashA, slashB) {
						hit++
					}
				}
			}
			if hit > 0 {
				a := uint8(int(c.A) * hit / (ss * ss))
				img.SetNRGBA(x, y, color.NRGBA{c.R, c.G, c.B, a})
			}
		}
	}
	return img
}

func eyeCovers(u, v, t float64, slashed bool, a, b [2]float64) bool {
	if slashed {
		d := segDist(u, v, a, b)
		if d < t/2 {
			return true
		}
		// Gap on one side of the slash so it reads as "crossed out".
		side := (b[0]-a[0])*(v-a[1]) - (b[1]-a[1])*(u-a[0])
		if d < t*1.4 && side > 0 {
			return false
		}
	}
	// Almond outline: |v| <= h(1-x^2), x = u/w.
	const w, h = 0.96, 0.68
	x := u / w
	if math.Abs(x) <= 1 {
		outer := h * (1 - x*x)
		inner := (h - t) * (1 - x*x)
		if math.Abs(v) <= outer && (math.Abs(v) > inner || math.Abs(x) > 1-t*0.6) {
			return true
		}
	}
	// Pupil.
	return u*u+v*v <= 0.3*0.3
}

func segDist(u, v float64, a, b [2]float64) float64 {
	dx, dy := b[0]-a[0], b[1]-a[1]
	k := ((u-a[0])*dx + (v-a[1])*dy) / (dx*dx + dy*dy)
	k = math.Max(0, math.Min(1, k))
	px, py := a[0]+k*dx-u, a[1]+k*dy-v
	return math.Hypot(px, py)
}

// newEyeButton adds the show / hide button. apply gets the new state
// (true = show the password) on every click; shown is the starting state.
func newEyeButton(parent walk.Container, shown bool, apply func(show bool)) *walk.PushButton {
	b, err := walk.NewPushButton(parent)
	if err != nil || b == nil {
		return nil
	}
	state := shown
	icons := map[bool]*walk.Bitmap{}
	ink := color.NRGBA{0x55, 0x5b, 0x66, 0xff}
	update := func() {
		dpi := b.DPI()
		px := 16 * dpi / 96
		bmp, ok := icons[state]
		if !ok {
			// Visible password shows the slashed eye ("hide"), hidden shows
			// the open eye ("show"), as most apps do.
			if nb, err := walk.NewBitmapFromImageForDPI(eyeImage(px, state, ink), dpi); err == nil {
				bmp = nb
				icons[state] = nb
			}
		}
		if bmp != nil {
			_ = b.SetImage(bmp)
			b.SetText("")
		} else if state {
			b.SetText("隐藏")
		} else {
			b.SetText("显示")
		}
		if state {
			_ = b.SetToolTipText("隐藏密码")
		} else {
			_ = b.SetToolTipText("显示密码")
		}
	}
	update()
	w := b.IntFrom96DPI(34)
	_ = b.SetMinMaxSizePixels(walk.Size{Width: w}, walk.Size{Width: w})
	b.Clicked().Attach(func() {
		state = !state
		update()
		apply(state)
	})
	return b
}

// setEditMasked switches a line edit between ●●● and plain text and repaints
// it (EM_SETPASSWORDCHAR does not repaint by itself).
func setEditMasked(e *walk.LineEdit, masked bool) {
	if e == nil {
		return
	}
	e.SetPasswordMode(masked)
	win.InvalidateRect(e.Handle(), nil, true)
	win.UpdateWindow(e.Handle())
}

// maskedText is what a hidden password label shows.
func maskedText(s string) string {
	if s == "" || s == "—" {
		return s
	}
	return "••••••••"
}
