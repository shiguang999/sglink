//go:build windows

package platform

import (
	"fmt"
	"strings"
	"unsafe"

	"mxpyrd/internal/session"

	"github.com/lxn/win"
)

// StretchSelfTest (v1.24) runs once on a viewer whose StretchDIBits failed:
// it draws bmp scaled to dstW x dstH into a hidden memory bitmap with a few
// combinations of filter, row order and scaling, and reports which ones
// work, for the log. Nothing is shown in the window. ok is true when the
// combination the viewer normally uses (HALFTONE, top-down, scaled) works.
func StretchSelfTest(ref win.HDC, dstW, dstH int, bmp *session.Bitmap) (report string, ok bool) {
	if bmp == nil || bmp.Width <= 0 || bmp.Height <= 0 || len(bmp.BGRA) < bmp.Width*bmp.Height*4 {
		return "无画面，跳过", false
	}
	if dstW <= 0 || dstH <= 0 {
		dstW, dstH = bmp.Width, bmp.Height
	}
	dc := win.CreateCompatibleDC(ref)
	if dc == 0 {
		return "创建内存 DC 失败", false
	}
	defer win.DeleteDC(dc)
	hbmp, _ := CreateDIB32Bits(ref, dstW, dstH)
	if hbmp == 0 {
		return "创建内存位图失败", false
	}
	defer win.DeleteObject(win.HGDIOBJ(hbmp))
	old := win.SelectObject(dc, win.HGDIOBJ(hbmp))
	defer win.SelectObject(dc, old)

	// bottom-up copy of the rows
	stride := bmp.Width * 4
	flipped := make([]byte, len(bmp.BGRA[:bmp.Height*stride]))
	for y := 0; y < bmp.Height; y++ {
		copy(flipped[y*stride:(y+1)*stride], bmp.BGRA[(bmp.Height-1-y)*stride:(bmp.Height-y)*stride])
	}
	try := func(halftone, brushOrg, bottomUp, scaled bool) string {
		var bi win.BITMAPINFO
		bi.BmiHeader = win.BITMAPINFOHEADER{
			BiSize: uint32(unsafe.Sizeof(win.BITMAPINFOHEADER{})), BiWidth: int32(bmp.Width),
			BiHeight: -int32(bmp.Height), BiPlanes: 1, BiBitCount: 32, BiCompression: win.BI_RGB,
		}
		bits := unsafe.Pointer(&bmp.BGRA[0])
		if bottomUp {
			bi.BmiHeader.BiHeight = int32(bmp.Height)
			bits = unsafe.Pointer(&flipped[0])
		}
		if halftone {
			win.SetStretchBltMode(dc, win.HALFTONE)
			if brushOrg {
				win.SetBrushOrgEx(dc, 0, 0, nil)
			}
		} else {
			win.SetStretchBltMode(dc, win.COLORONCOLOR)
		}
		w, h := dstW, dstH
		if !scaled {
			w, h = bmp.Width, bmp.Height
			if w > dstW {
				w = dstW
			}
			if h > dstH {
				h = dstH
			}
		}
		n := stretchDIBits(dc, 0, 0, int32(w), int32(h), 0, 0, int32(bmp.Width), int32(bmp.Height), bits, &bi)
		if n == 0 || n == -1 {
			return "失败"
		}
		return "成功"
	}
	normal := try(true, true, false, true)
	parts := []string{
		"HALFTONE 自上而下 缩放（平时用的）：" + normal,
		"HALFTONE 不设画刷原点：" + try(true, false, false, true),
		"HALFTONE 自下而上：" + try(true, true, true, true),
		"COLORONCOLOR 自上而下：" + try(false, false, false, true),
		"COLORONCOLOR 自下而上：" + try(false, false, true, true),
		"不缩放：" + try(true, true, false, false),
	}
	return fmt.Sprintf("%dx%d→%dx%d，%s", bmp.Width, bmp.Height, dstW, dstH, strings.Join(parts, "；")), normal == "成功"
}
