//go:build windows

package platform

import (
	"unsafe"

	"mxpyrd/internal/session"

	"github.com/lxn/win"
)

var procGetPixel = modGdi32.NewProc("GetPixel")

// CreateDIB32 makes a top-down 32-bit DIB section of w x h pixels. Drawing
// into a DIB section is done by GDI itself in software, so it does not
// depend on the display driver (some old Intel drivers fail StretchDIBits
// into device-dependent bitmaps, leaving the viewer white or black).
func CreateDIB32(hdc win.HDC, w, h int) win.HBITMAP {
	b, _ := CreateDIB32Bits(hdc, w, h)
	return b
}

// CreateDIB32Bits is CreateDIB32 that also returns the pixel memory
// (w*h*4 bytes, top-down BGRA).
func CreateDIB32Bits(hdc win.HDC, w, h int) (win.HBITMAP, unsafe.Pointer) {
	bi := win.BITMAPINFOHEADER{
		BiSize:        uint32(unsafe.Sizeof(win.BITMAPINFOHEADER{})),
		BiWidth:       int32(w),
		BiHeight:      -int32(h),
		BiPlanes:      1,
		BiBitCount:    32,
		BiCompression: win.BI_RGB,
	}
	var bits unsafe.Pointer
	hbmp := win.CreateDIBSection(hdc, &bi, win.DIB_RGB_COLORS, &bits, 0, 0)
	if bits == nil {
		if hbmp != 0 {
			win.DeleteObject(win.HGDIOBJ(hbmp))
		}
		return 0, nil
	}
	return hbmp, bits
}

// ScaleInto draws bmp into the top-down BGRA buffer bits (w x h) at the
// rectangle dx, dy, dw, dh, in Go, after filling the buffer black. It needs
// nothing from GDI or the display driver (v1.23: an old Yoga Book's
// StretchDIBits failed even into a DIB section). v1.24: bilinear instead of
// nearest-neighbour, so text scaled down to the window is not jagged.
func ScaleInto(bits unsafe.Pointer, w, h int, dx, dy, dw, dh int, bmp *session.Bitmap) {
	if bits == nil || w <= 0 || h <= 0 || bmp == nil || bmp.Width <= 0 || bmp.Height <= 0 ||
		len(bmp.BGRA) < bmp.Width*bmp.Height*4 {
		return
	}
	dst := unsafe.Slice((*uint32)(bits), w*h)
	for i := range dst {
		dst[i] = 0xFF000000
	}
	if dw <= 0 || dh <= 0 {
		return
	}
	src := unsafe.Slice((*uint32)(unsafe.Pointer(&bmp.BGRA[0])), bmp.Width*bmp.Height)
	ScaleBilinear(dst, w, h, dx, dy, dw, dh, src, bmp.Width, bmp.Height)
}

// ScaleBilinear scales src (sw x sh, 0xAARRGGBB words) into the rectangle
// dx, dy, dw, dh of dst (w x h), clipped to dst. 1:1 is a straight copy.
func ScaleBilinear(dst []uint32, w, h, dx, dy, dw, dh int, src []uint32, sw, sh int) {
	if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
		return
	}
	if dw == sw && dh == sh {
		for y := 0; y < dh; y++ {
			ty := dy + y
			if ty < 0 || ty >= h {
				continue
			}
			for x := 0; x < dw; x++ {
				tx := dx + x
				if tx >= 0 && tx < w {
					dst[ty*w+tx] = src[y*sw+x] | 0xFF000000
				}
			}
		}
		return
	}
	// Source coordinate of each destination pixel centre, 8-bit fraction.
	type tap struct{ i0, i1, f int }
	taps := func(n, sn int) []tap {
		t := make([]tap, n)
		for k := 0; k < n; k++ {
			c := ((2*k+1)*sn*256)/(2*n) - 128
			if c < 0 {
				c = 0
			}
			i0, f := c>>8, c&255
			if i0 >= sn-1 {
				i0, f = sn-1, 0
			}
			i1 := i0 + 1
			if i1 >= sn {
				i1 = sn - 1
			}
			t[k] = tap{i0, i1, f}
		}
		return t
	}
	xt, yt := taps(dw, sw), taps(dh, sh)
	for y := 0; y < dh; y++ {
		ty := dy + y
		if ty < 0 || ty >= h {
			continue
		}
		r0 := src[yt[y].i0*sw : yt[y].i0*sw+sw]
		r1 := src[yt[y].i1*sw : yt[y].i1*sw+sw]
		fy := uint32(yt[y].f)
		drow := dst[ty*w : ty*w+w]
		for x := 0; x < dw; x++ {
			tx := dx + x
			if tx < 0 || tx >= w {
				continue
			}
			t := xt[x]
			fx := uint32(t.f)
			a, b, c, d := r0[t.i0], r0[t.i1], r1[t.i0], r1[t.i1]
			if a == b && a == c && a == d {
				drow[tx] = a | 0xFF000000
				continue
			}
			w00 := (256 - fx) * (256 - fy)
			w01 := fx * (256 - fy)
			w10 := (256 - fx) * fy
			w11 := fx * fy
			var out uint32
			for sh := uint(0); sh < 24; sh += 8 {
				v := (a>>sh&255)*w00 + (b>>sh&255)*w01 + (c>>sh&255)*w10 + (d>>sh&255)*w11
				out |= ((v + 32768) >> 16) << sh
			}
			drow[tx] = out | 0xFF000000
		}
	}
}

// GetPixel reads one pixel of a DC as r, g, b; ok is false when the point
// cannot be read (outside the clip area, or a device that does not support it).
func GetPixel(hdc win.HDC, x, y int) (r, g, b uint8, ok bool) {
	c, _, _ := procGetPixel.Call(uintptr(hdc), uintptr(int32(x)), uintptr(int32(y)))
	if uint32(c) == 0xFFFFFFFF {
		return 0, 0, 0, false
	}
	return uint8(c), uint8(c >> 8), uint8(c >> 16), true
}
