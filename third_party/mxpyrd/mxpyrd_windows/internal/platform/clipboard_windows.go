//go:build windows

package platform

import (
	"errors"
	"syscall"
	"time"
	"unsafe"

	"github.com/lxn/win"
)

// MaxClipboardBytes caps how much text is read from or written to the
// clipboard. Huge clipboard contents (logs, source files) are skipped instead
// of flooding the session.
const MaxClipboardBytes = 256 << 10

// Clipboard reads and writes the Windows text clipboard (CF_UNICODETEXT).
// Images, file lists and other formats are deliberately ignored.
type Clipboard struct{}

// NewClipboard returns a clipboard accessor.
func NewClipboard() *Clipboard {
	return &Clipboard{}
}

func openClipboard() bool {
	owner := clipboardOwner()
	for i := 0; i < 8; i++ {
		if win.OpenClipboard(owner) {
			return true
		}
		time.Sleep(8 * time.Millisecond)
	}
	return false
}

// Text returns the current clipboard text. It returns an empty string when the
// clipboard holds no text.
func (c *Clipboard) Text() (string, error) {
	if !openClipboard() {
		return "", errors.New("剪贴板被其他程序占用")
	}
	defer win.CloseClipboard()

	if !win.IsClipboardFormatAvailable(win.CF_UNICODETEXT) {
		return "", nil
	}
	h := win.GetClipboardData(win.CF_UNICODETEXT)
	if h == 0 {
		return "", nil
	}
	ptr := win.GlobalLock(win.HGLOBAL(h))
	if ptr == nil {
		return "", errors.New("无法锁定剪贴板数据")
	}
	defer win.GlobalUnlock(win.HGLOBAL(h))

	size := int(globalSize(win.HGLOBAL(h)))
	if size <= 0 {
		return "", nil
	}
	if size > MaxClipboardBytes {
		return "", errors.New("剪贴板文本过大")
	}
	buf := unsafe.Slice((*uint16)(ptr), size/2)
	return syscall.UTF16ToString(buf), nil
}

// SetText replaces the clipboard with the given text.
func (c *Clipboard) SetText(text string) error {
	if text == "" {
		return nil
	}
	if len(text) > MaxClipboardBytes {
		return errors.New("剪贴板文本过大")
	}
	utf16Text, err := syscall.UTF16FromString(text)
	if err != nil {
		return err
	}

	if !openClipboard() {
		return errors.New("剪贴板被其他程序占用")
	}
	defer win.CloseClipboard()

	if !win.EmptyClipboard() {
		return errors.New("清空剪贴板失败")
	}

	size := uintptr(len(utf16Text) * 2)
	h := win.GlobalAlloc(win.GMEM_MOVEABLE, size)
	if h == 0 {
		return errors.New("分配剪贴板内存失败")
	}
	ptr := win.GlobalLock(h)
	if ptr == nil {
		win.GlobalFree(h)
		return errors.New("锁定剪贴板内存失败")
	}
	dst := unsafe.Slice((*uint16)(ptr), len(utf16Text))
	copy(dst, utf16Text)
	win.GlobalUnlock(h)

	if win.SetClipboardData(win.CF_UNICODETEXT, win.HANDLE(h)) == 0 {
		win.GlobalFree(h)
		return errors.New("写入剪贴板失败")
	}
	return nil
}
