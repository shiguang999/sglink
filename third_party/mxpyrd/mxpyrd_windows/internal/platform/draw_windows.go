//go:build windows

package platform

import (
	"errors"
	"fmt"
	"syscall"
	"unsafe"

	"github.com/lxn/win"

	"mxpyrd/internal/session"
)

// StretchBitmap paints a decoded frame into a device context, scaling it to
// the destination rectangle. It talks to gdi32 directly because the walk
// bitmap helpers convert images pixel by pixel, which is far too slow for
// video.
func StretchBitmap(hdc win.HDC, dstX, dstY, dstW, dstH int, bmp *session.Bitmap) error {
	return StretchBitmapMode(hdc, dstX, dstY, dstW, dstH, bmp, true)
}

// StretchBitmapMode is StretchBitmap with a choice of filter: smooth uses
// HALFTONE (sharp text when scaled, but slow: tens of milliseconds for a
// 2560x1600 picture), otherwise COLORONCOLOR, which is several times faster
// and is used while the picture is moving. At 1:1 the two look the same.
func StretchBitmapMode(hdc win.HDC, dstX, dstY, dstW, dstH int, bmp *session.Bitmap, smooth bool) error {
	if bmp == nil || bmp.Width <= 0 || bmp.Height <= 0 {
		return errors.New("无效的位图")
	}
	if len(bmp.BGRA) < bmp.Width*bmp.Height*4 {
		return errors.New("位图数据不完整")
	}
	if dstW <= 0 || dstH <= 0 {
		return nil
	}

	var bi win.BITMAPINFO
	bi.BmiHeader = win.BITMAPINFOHEADER{
		BiSize:        uint32(unsafe.Sizeof(win.BITMAPINFOHEADER{})),
		BiWidth:       int32(bmp.Width),
		BiHeight:      -int32(bmp.Height),
		BiPlanes:      1,
		BiBitCount:    32,
		BiCompression: win.BI_RGB,
	}

	if smooth && (dstW != bmp.Width || dstH != bmp.Height) {
		win.SetStretchBltMode(hdc, win.HALFTONE)
		win.SetBrushOrgEx(hdc, 0, 0, nil)
	} else {
		win.SetStretchBltMode(hdc, win.COLORONCOLOR)
	}

	lines := stretchDIBits(hdc,
		int32(dstX), int32(dstY), int32(dstW), int32(dstH),
		0, 0, int32(bmp.Width), int32(bmp.Height),
		unsafe.Pointer(&bmp.BGRA[0]), &bi)
	if lines == 0 || lines == -1 {
		// 0 is failure; GDI_ERROR (-1) too. Other negative counts are
		// mirrored content and still drawn.
		why := ""
		if e, ok := lastStretchErr.(syscall.Errno); ok && e != 0 {
			why = fmt.Sprintf("，错误 %d：%v", uint32(e), e)
		}
		return fmt.Errorf("绘制画面失败 (StretchDIBits 返回 %d%s，%dx%d→%dx%d)", lines, why, bmp.Width, bmp.Height, dstW, dstH)
	}
	return nil
}
