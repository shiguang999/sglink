//go:build windows

package platform

import (
	"strings"
	"syscall"
	"unsafe"

	"github.com/lxn/win"
)

const (
	mfString       = 0x0000
	mfChecked      = 0x0008
	tpmReturnCmd   = 0x0100
	tpmCenterAlign = 0x0004
)

// ShowPopupMenu displays a native popup menu just below anchor and returns the
// index of the selected item, or -1 when the user dismissed it. checked marks
// the item that should show a check mark.
func ShowPopupMenu(owner, anchor win.HWND, items []string, checked int) int {
	var r win.RECT
	if !win.GetWindowRect(anchor, &r) {
		return -1
	}
	// Center the whole popup under the button, not just its text.
	return ShowPopupMenuAt(owner, r.Left+(r.Right-r.Left)/2, r.Bottom, items, checked)
}

// ShowPopupMenuAt displays a native popup menu centered on screen point
// (x, y), top edge at y (v2.0: under a button of the Wails toolbar).
func ShowPopupMenuAt(owner win.HWND, x, y int32, items []string, checked int) int {
	hmenu := win.CreatePopupMenu()
	if hmenu == 0 {
		return -1
	}
	defer win.DestroyMenu(hmenu)

	const idBase = 100
	// Native menus have no centered-text style, so pad each label with spaces
	// to the width of the longest one; the extra spaces center the visible
	// text in the popup.
	items = centerLabels(items)
	for i, item := range items {
		flags := uintptr(mfString)
		if i == checked {
			flags |= mfChecked
		}
		text, err := syscall.UTF16PtrFromString(item)
		if err != nil {
			continue
		}
		_, _, _ = procAppendMenu.Call(uintptr(hmenu), flags, uintptr(idBase+i), uintptr(unsafe.Pointer(text)))
	}

	cmd := win.TrackPopupMenuEx(hmenu, tpmReturnCmd|tpmCenterAlign, x, y, owner, nil)
	if int(cmd) < idBase {
		return -1
	}
	return int(cmd) - idBase
}

// centerLabels pads labels with spaces so their visible text is centered in
// the native popup menu.
func centerLabels(items []string) []string {
	var ncm win.NONCLIENTMETRICS
	ncm.CbSize = uint32(unsafe.Sizeof(ncm))
	if !win.SystemParametersInfo(win.SPI_GETNONCLIENTMETRICS, ncm.CbSize, unsafe.Pointer(&ncm), 0) {
		return items
	}
	font := win.CreateFontIndirect(&ncm.LfMenuFont)
	if font == 0 {
		return items
	}
	defer win.DeleteObject(win.HGDIOBJ(font))

	hdc := win.GetDC(0)
	if hdc == 0 {
		return items
	}
	defer win.ReleaseDC(0, hdc)
	old := win.SelectObject(hdc, win.HGDIOBJ(font))
	defer win.SelectObject(hdc, old)

	measure := func(s string) int {
		p, err := syscall.UTF16PtrFromString(s)
		if err != nil {
			return 0
		}
		var sz win.SIZE
		if !win.GetTextExtentPoint32(hdc, p, int32(len([]rune(s))), &sz) {
			return 0
		}
		return int(sz.CX)
	}

	space := measure(" ")
	if space <= 0 {
		return items
	}
	maxWidth := 0
	widths := make([]int, len(items))
	for i, item := range items {
		widths[i] = measure(item)
		if widths[i] > maxWidth {
			maxWidth = widths[i]
		}
	}

	out := make([]string, len(items))
	for i, item := range items {
		n := (maxWidth - widths[i]) / (2 * space)
		if n <= 0 {
			out[i] = item
			continue
		}
		pad := strings.Repeat(" ", n)
		out[i] = pad + item + pad
	}
	return out
}
