//go:build windows

package platform

import (
	"errors"
	"fmt"
	"strings"
	"sync"
	"syscall"
	"time"
	"unsafe"

	"github.com/lxn/win"

	"mxpyrd/internal/session"
)

// Capturer is the unified screen capture source. The GDI backend is always
// available; on Windows 8+ builds made with cgo it adds the DXGI Desktop
// Duplication backend, which reads frames straight from the GPU and reports
// its own dirty rectangles. DXGI is preferred for a single monitor, while the
// whole virtual desktop, Windows 7 and every DXGI failure fall back to GDI.
type Capturer struct {
	mu       sync.Mutex
	screenDC win.HDC
	memDC    win.HDC
	hbmp     win.HBITMAP
	oldObj   win.HGDIOBJ
	bits     unsafe.Pointer
	buf      []byte
	w, h     int
	closed   bool

	// Last captured area in virtual desktop coordinates. It normalizes the
	// cursor position over exactly the region the viewer is looking at.
	lastX, lastY, lastW, lastH int

	dxgi dxgiSource
	// dxgiErr remembers why the DXGI backend was not used, so the log can
	// explain which capture path is active.
	dxgiErr error

	// lastPath is the capture path that actually produced the last frame, and
	// pathCb reports changes of it. Having DXGI available does not mean every
	// frame goes through it (a multi-monitor "all screens" request falls back to
	// GDI), so the log must follow the real path.
	lastPath string
	pathCb   func(string)

	// thr is set when desktop following is on (service agent): every GDI and
	// DXGI call then runs on one OS thread attached to the input desktop.
	thr    *deskThread
	deskCb func(string)
}

// SetDesktopCallback registers a callback for input desktop switches (only
// reported when desktop following is enabled).
func (c *Capturer) SetDesktopCallback(f func(string)) {
	c.mu.Lock()
	c.deskCb = f
	c.mu.Unlock()
}

// onDesktopSwitch runs on the capture thread right after it attached to a new
// input desktop. The screen DC belongs to the old desktop, so GDI starts over;
// DXGI notices the switch by itself (access lost) and re-opens later.
func (c *Capturer) onDesktopSwitch(name string) {
	c.mu.Lock()
	if c.memDC != 0 {
		if c.hbmp != 0 {
			win.SelectObject(c.memDC, c.oldObj)
			win.DeleteObject(win.HGDIOBJ(c.hbmp))
			c.hbmp = 0
		}
		win.DeleteDC(c.memDC)
		c.memDC = 0
	}
	c.w, c.h = 0, 0
	if c.screenDC != 0 {
		win.ReleaseDC(0, c.screenDC)
	}
	c.screenDC = win.GetDC(0)
	cb := c.deskCb
	c.mu.Unlock()
	if cb != nil {
		cb(name)
	}
}

// SetPathCallback registers a callback that fires whenever the effective
// capture path changes between DXGI and GDI.
func (c *Capturer) SetPathCallback(f func(string)) {
	c.mu.Lock()
	c.pathCb = f
	c.mu.Unlock()
}

// notePath records the capture path used for one frame and reports a change.
// The callback is invoked without holding the lock: it logs, which marshals
// onto the UI thread.
func (c *Capturer) notePath(name string) {
	c.mu.Lock()
	changed := c.lastPath != name
	c.lastPath = name
	cb := c.pathCb
	c.mu.Unlock()
	if changed && cb != nil {
		cb(name)
	}
}

// dxgiSource is the optional Desktop Duplication backend. Exactly one of
// dxgi_backend_windows.go (cgo) and dxgi_stub_windows.go (!cgo) is compiled,
// so the rest of the package never depends on a C toolchain.
type dxgiSource interface {
	handlesMonitor(monitor int) bool
	captureDirty(maxWidth, monitor int) (*session.Image, []session.DirtyRect, bool, error)
	// firstPending is how long a fresh duplicator has been waiting for its
	// first frame (0 when not waiting).
	firstPending() time.Duration
	Monitors() []session.Monitor
	Close()
	// setGPU (v1.28): hand frames over as textures (see session.Image).
	setGPU(on bool)
}

// newDXGISource is assigned by the backend file that was compiled in.
var newDXGISource func() (dxgiSource, error)

// errDXGIUnavailable means the DXGI backend cannot serve this request, so the
// caller should use GDI for it.
var errDXGIUnavailable = errors.New("DXGI 采集不可用")

// dxgiFirstFrameWait is how long a fresh duplicator may stay silent before
// the frame is taken through GDI instead.
const dxgiFirstFrameWait = 300 * time.Millisecond

// errDXGILost means the duplicator lost access (lock screen, UAC secure
// desktop, display mode change). It is transient: keep the backend and retry
// after a short delay instead of dropping to GDI permanently.
var errDXGILost = errors.New("DXGI 访问暂时丢失")

// CaptureBackend selects the active screen capture implementation.
type CaptureBackend string

const (
	// BackendAuto tries Desktop Duplication and falls back to GDI.
	BackendAuto CaptureBackend = ""
	// BackendDXGI forces Desktop Duplication (Win8+); errors if unavailable.
	BackendDXGI CaptureBackend = "dxgi"
	// BackendGDI forces GDI BitBlt (all Windows versions).
	BackendGDI CaptureBackend = "gdi"
)

// NewCaptureSource creates a screen capture source. DXGI Desktop Duplication is
// used for single-monitor streaming when the build has cgo and the system is
// Windows 8 or later; everything else stays on GDI. The returned value
// implements session.ScreenSource and must be Closed.
func NewCaptureSource(backend CaptureBackend) (*Capturer, error) {
	if !followDesktop.Load() {
		return newCaptureSource(backend)
	}
	var c *Capturer
	thr := newDeskThread(1, func(name string) {
		if c != nil {
			c.onDesktopSwitch(name)
		}
	})
	thr.onFail = func(msg string) {
		if c == nil {
			return
		}
		c.mu.Lock()
		cb := c.deskCb
		c.mu.Unlock()
		if cb != nil {
			cb("无法跟随到 " + msg)
		}
	}
	var err error
	thr.do(func() { c, err = newCaptureSource(backend) })
	if err != nil {
		thr.stop()
		return nil, err
	}
	c.thr = thr
	return c, nil
}

func newCaptureSource(backend CaptureBackend) (*Capturer, error) {
	watchDisplayState()
	c, err := newGDIcapturer()
	if err != nil {
		return nil, err
	}

	if backend == BackendGDI || newDXGISource == nil {
		if backend == BackendDXGI {
			c.Close()
			return nil, errDXGIUnavailable
		}
		return c, nil
	}

	src, derr := newDXGISource()
	if derr != nil {
		if backend == BackendDXGI {
			c.Close()
			return nil, derr
		}
		c.dxgiErr = derr
		return c, nil
	}
	c.dxgi = src
	return c, nil
}

// BackendName describes the capture backend that is actually in use, for the
// log. It makes it easy to confirm whether DXGI acceleration is active.
func (c *Capturer) BackendName() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.dxgi != nil {
		return "DXGI 桌面复制"
	}
	if c.dxgiErr != nil {
		return "GDI（DXGI 不可用：" + c.dxgiErr.Error() + "）"
	}
	return "GDI"
}

// newGDIcapturer acquires the screen device context.
func newGDIcapturer() (*Capturer, error) {
	dc := win.GetDC(0)
	if dc == 0 {
		return nil, errors.New("无法获取屏幕设备上下文")
	}
	return &Capturer{screenDC: dc}, nil
}

// Close releases every backend.
// SetGPUCapture implements session.GPUCaptureSource (v1.28): DXGI frames
// stay on the graphics card for a texture encoder; GDI ignores it.
func (c *Capturer) SetGPUCapture(on bool) {
	run := func() {
		c.mu.Lock()
		dx := c.dxgi
		c.mu.Unlock()
		if dx != nil {
			dx.setGPU(on)
		}
	}
	if thr := c.thr; thr != nil {
		thr.do(run)
		return
	}
	run()
}

func (c *Capturer) Close() {
	if thr := c.thr; thr != nil {
		thr.do(c.closeImpl)
		thr.stop()
		return
	}
	c.closeImpl()
}

func (c *Capturer) closeImpl() {
	c.mu.Lock()
	if c.closed {
		c.mu.Unlock()
		return
	}
	c.closed = true
	dx := c.dxgi
	c.dxgi = nil

	if c.memDC != 0 {
		if c.hbmp != 0 {
			win.SelectObject(c.memDC, c.oldObj)
			win.DeleteObject(win.HGDIOBJ(c.hbmp))
			c.hbmp = 0
		}
		win.DeleteDC(c.memDC)
		c.memDC = 0
	}
	if c.screenDC != 0 {
		win.ReleaseDC(0, c.screenDC)
		c.screenDC = 0
	}
	c.mu.Unlock()

	if dx != nil {
		dx.Close()
	}
}

// Size returns the size of the whole virtual desktop in physical pixels.
func (c *Capturer) Size() (int, int) {
	vw := int(win.GetSystemMetrics(win.SM_CXVIRTUALSCREEN))
	vh := int(win.GetSystemMetrics(win.SM_CYVIRTUALSCREEN))
	return vw, vh
}

// Monitors enumerates the physical displays in virtual desktop coordinates.
func (c *Capturer) Monitors() []session.Monitor {
	return enumerateMonitorsGDI()
}

// Monitor enumeration state. syscall.NewCallback never frees a callback and
// a process gets at most about 2000 of them, so the EnumDisplayMonitors
// callback is a single top-level function created once; it appends to
// enumMonitors under enumMu. Creating a closure callback per call (as before
// v1.11.3) crashed the host with "too many callback functions" after a couple
// of thousand captured frames.
var (
	enumMu       sync.Mutex
	enumMonitors []session.Monitor
	enumCallback uintptr
	enumOnce     sync.Once
)

func enumMonitorProc(hMon uintptr, hdc uintptr, rect uintptr, data uintptr) uintptr {
	var mi win.MONITORINFO
	mi.CbSize = uint32(unsafe.Sizeof(mi))
	if win.GetMonitorInfo(win.HMONITOR(hMon), &mi) {
		enumMonitors = append(enumMonitors, session.Monitor{
			X:       int(mi.RcMonitor.Left),
			Y:       int(mi.RcMonitor.Top),
			Width:   int(mi.RcMonitor.Right - mi.RcMonitor.Left),
			Height:  int(mi.RcMonitor.Bottom - mi.RcMonitor.Top),
			Primary: mi.DwFlags&win.MONITORINFOF_PRIMARY != 0,
		})
	}
	return 1
}

// enumerateMonitorsGDI lists the physical displays through EnumDisplayMonitors.
func enumerateMonitorsGDI() []session.Monitor {
	enumOnce.Do(func() { enumCallback = syscall.NewCallback(enumMonitorProc) })
	enumMu.Lock()
	defer enumMu.Unlock()
	enumMonitors = nil
	_, _, _ = procEnumDisplayMonitors.Call(0, 0, enumCallback, 0)
	out := enumMonitors
	enumMonitors = nil
	return out
}

// Capture returns a freshly grabbed frame, scaled down so that its width is at
// most maxWidth. A maxWidth of zero keeps the native resolution. monitor
// selects one display (-1 captures the whole virtual desktop).
func (c *Capturer) Capture(maxWidth, monitor int) (*session.Image, error) {
	img, _, _, err := c.CaptureDirty(maxWidth, monitor)
	return img, err
}

// CaptureDirty grabs a frame and, when the active backend can report its own
// changed regions (DXGI Desktop Duplication), returns them as dirty so the host
// does not have to diff the whole frame on the CPU. native is false when the
// caller must diff by itself; a nil image with native=true means "no new frame
// this tick".
func (c *Capturer) CaptureDirty(maxWidth, monitor int) (img *session.Image, dirty []session.DirtyRect, native bool, err error) {
	if thr := c.thr; thr != nil {
		thr.do(func() { img, dirty, native, err = c.captureDirty(maxWidth, monitor) })
		return
	}
	return c.captureDirty(maxWidth, monitor)
}

func (c *Capturer) captureDirty(maxWidth, monitor int) (*session.Image, []session.DirtyRect, bool, error) {
	c.mu.Lock()
	dx := c.dxgi
	c.mu.Unlock()

	if dx != nil && dx.handlesMonitor(monitor) {
		img, dirty, native, err := dx.captureDirty(maxWidth, monitor)
		if err == nil && img == nil && dx.firstPending() >= dxgiFirstFrameWait {
			// DXGI has not produced its first frame (display off, or a
			// static desktop right after the duplicator was rebuilt on a
			// desktop switch). Before v1.19.1 nothing was sent at all and
			// the viewer stayed on 「正在接收画面」 forever: read the
			// desktop through GDI until DXGI delivers.
			c.notePath("GDI BitBlt（DXGI 无首帧）")
			gimg, gerr := c.captureGDI(maxWidth, monitor)
			return gimg, nil, false, gerr
		}
		if err == nil {
			if img != nil {
				c.setLastRect(monitor)
			}
			c.notePath("DXGI 桌面复制")
			return img, dirty, native, nil
		}
		if errors.Is(err, errDXGILost) {
			// Transient: fall back to GDI for this tick only. The DXGI backend
			// re-opens automatically after its retry delay (e.g. once the user
			// unlocks the screen), so DXGI does not stay lost forever.
		} else if errors.Is(err, errDXGIUnavailable) {
			c.dropDXGI()
		}
	}

	c.notePath("GDI BitBlt")
	img, err := c.captureGDI(maxWidth, monitor)
	return img, nil, false, err
}

// dropDXGI disables the DXGI backend after a fatal error (access lost, device
// removed, secure desktop). The session keeps running on GDI.
func (c *Capturer) dropDXGI() {
	c.mu.Lock()
	dx := c.dxgi
	c.dxgi = nil
	if dx != nil && c.dxgiErr == nil {
		// Remember it: the log then shows the session silently continued on GDI
		// after a lock screen, resolution change or driver reset.
		c.dxgiErr = errors.New("会话中断，已回退 GDI")
	}
	c.mu.Unlock()
	if dx != nil {
		dx.Close()
	}
}

// setLastRect records the area that was just captured so Cursor() can normalize
// the pointer position over it.
func (c *Capturer) setLastRect(monitor int) {
	x, y, w, h := 0, 0, 0, 0
	if monitor >= 0 {
		all := enumerateMonitorsGDI()
		if monitor < len(all) {
			m := all[monitor]
			x, y, w, h = m.X, m.Y, m.Width, m.Height
		}
	}
	if w <= 0 || h <= 0 {
		x = int(win.GetSystemMetrics(win.SM_XVIRTUALSCREEN))
		y = int(win.GetSystemMetrics(win.SM_YVIRTUALSCREEN))
		w = int(win.GetSystemMetrics(win.SM_CXVIRTUALSCREEN))
		h = int(win.GetSystemMetrics(win.SM_CYVIRTUALSCREEN))
	}
	c.mu.Lock()
	c.lastX, c.lastY, c.lastW, c.lastH = x, y, w, h
	c.mu.Unlock()
}

// captureGDI grabs the desktop through StretchBlt.
func (c *Capturer) captureGDI(maxWidth, monitor int) (*session.Image, error) {
	c.mu.Lock()
	defer c.mu.Unlock()

	if c.closed {
		return nil, errors.New("抓屏器已关闭")
	}
	if fakeLocked.Load() && !followDesktop.Load() {
		// MXPYRD_FAKE_SCREEN=locked: what a user process sees on the secure desktop.
		return nil, errors.New("抓屏失败 (BitBlt)")
	}

	vx := int(win.GetSystemMetrics(win.SM_XVIRTUALSCREEN))
	vy := int(win.GetSystemMetrics(win.SM_YVIRTUALSCREEN))
	vw := int(win.GetSystemMetrics(win.SM_CXVIRTUALSCREEN))
	vh := int(win.GetSystemMetrics(win.SM_CYVIRTUALSCREEN))
	if vw <= 0 || vh <= 0 {
		return nil, errors.New("无法读取桌面尺寸")
	}

	srcX, srcY, srcW, srcH := vx, vy, vw, vh
	if monitor >= 0 {
		all := enumerateMonitorsGDI()
		if monitor < len(all) {
			m := all[monitor]
			if m.Width > 0 && m.Height > 0 {
				srcX, srcY, srcW, srcH = m.X, m.Y, m.Width, m.Height
			}
		}
	}

	tw, th := scaleSize(srcW, srcH, maxWidth)
	if err := c.ensure(tw, th); err != nil {
		return nil, err
	}

	if tw == srcW && th == srcH {
		// 1:1 copy: BitBlt is a straight copy, while StretchBlt in HALFTONE
		// mode filters every pixel even when nothing is scaled.
		if !win.BitBlt(c.memDC, 0, 0, int32(tw), int32(th), c.screenDC, int32(srcX), int32(srcY), win.SRCCOPY) {
			return nil, errors.New("抓屏失败 (BitBlt)")
		}
	} else {
		win.SetStretchBltMode(c.memDC, win.HALFTONE)
		win.SetBrushOrgEx(c.memDC, 0, 0, nil)
		if !win.StretchBlt(c.memDC, 0, 0, int32(tw), int32(th), c.screenDC, int32(srcX), int32(srcY), int32(srcW), int32(srcH), win.SRCCOPY) {
			return nil, errors.New("抓屏失败 (StretchBlt)")
		}
	}

	c.lastX, c.lastY, c.lastW, c.lastH = srcX, srcY, srcW, srcH

	// The cursor is deliberately NOT baked into the frame: the host streams its
	// position on a separate channel and the viewer draws it locally, so
	// pointer movement never triggers dirty tiles.
	n := tw * th * 4
	pixels := unsafe.Slice((*byte)(c.bits), n)
	copy(c.buf[:n], pixels)

	return &session.Image{
		Width:  tw,
		Height: th,
		Stride: tw * 4,
		BGRA:   c.buf[:n],
	}, nil
}

// Cursor returns the remote cursor's state normalized over the last captured
// area. It never bakes the cursor into a frame.
func (c *Capturer) Cursor() (cur session.Cursor) {
	if thr := c.thr; thr != nil {
		thr.do(func() { cur = c.cursor() })
		return
	}
	return c.cursor()
}

func (c *Capturer) cursor() session.Cursor {
	c.mu.Lock()
	x, y, w, h := c.lastX, c.lastY, c.lastW, c.lastH
	c.mu.Unlock()

	cur := session.Cursor{Shape: session.CursorHidden}
	var ci cursorInfo
	if !getCursorInfo(&ci) {
		return cur
	}
	if ci.flags&cursorShowing == 0 || ci.hCursor == 0 {
		return cur
	}

	cx := int(ci.ptScreenPos.X)
	cy := int(ci.ptScreenPos.Y)
	if w <= 0 || h <= 0 {
		return cur
	}
	if cx < x || cy < y || cx >= x+w || cy >= y+h {
		return cur
	}

	cur.Visible = true
	nx := 0
	if w > 1 {
		nx = int((cx - x) * 65535 / (w - 1))
	}
	ny := 0
	if h > 1 {
		ny = int((cy - y) * 65535 / (h - 1))
	}
	cur.NX = clamp16(nx)
	cur.NY = clamp16(ny)
	cur.Shape = cursorShapeFor()
	return cur
}

func clamp16(v int) uint16 {
	if v < 0 {
		return 0
	}
	if v > 65535 {
		return 65535
	}
	return uint16(v)
}

// cursorShapeFor maps the current cursor to a CursorShape by comparing its
// handle against the standard resource cursors. Different Windows versions
// may return distinct handles; anything unrecognized maps to Arrow (safe).
func cursorShapeFor() session.CursorShape {
	var ci cursorInfo
	ci.cbSize = uint32(unsafe.Sizeof(ci))
	if !getCursorInfo(&ci) || ci.hCursor == 0 {
		return session.CursorHidden
	}

	c := win.HICON(ci.hCursor)
	switch c {
	case win.HICON(win.LoadCursor(0, makeIntResource(idcArrow))):
		return session.CursorArrow
	case win.HICON(win.LoadCursor(0, makeIntResource(idcWait))):
		return session.CursorWait
	case win.HICON(win.LoadCursor(0, makeIntResource(idcCross))):
		return session.CursorCross
	case win.HICON(win.LoadCursor(0, makeIntResource(idcIBeam))):
		return session.CursorIBeam
	case win.HICON(win.LoadCursor(0, makeIntResource(idcHand))):
		return session.CursorHand
	default:
		return session.CursorArrow
	}
}

// makeIntResource builds a resource-name pointer from a numeric resource id.
func makeIntResource(id uintptr) *uint16 {
	p := id
	return (*uint16)(uintptrToPointer(p))
}

const (
	idcArrow = 32512
	idcWait  = 32514
	idcCross = 32515
	idcIBeam = 32513
	idcHand  = 32649 // not on all systems; falls back to Arrow
)

func (c *Capturer) ensure(w, h int) error {
	if c.memDC == 0 {
		dc := win.CreateCompatibleDC(c.screenDC)
		if dc == 0 {
			return errors.New("创建内存 DC 失败")
		}
		c.memDC = dc
	}

	if c.w == w && c.h == h && c.hbmp != 0 {
		return nil
	}

	if c.hbmp != 0 {
		win.SelectObject(c.memDC, c.oldObj)
		win.DeleteObject(win.HGDIOBJ(c.hbmp))
		c.hbmp = 0
	}

	bi := win.BITMAPINFOHEADER{
		BiSize:        uint32(unsafe.Sizeof(win.BITMAPINFOHEADER{})),
		BiWidth:       int32(w),
		BiHeight:      -int32(h), // top-down DIB
		BiPlanes:      1,
		BiBitCount:    32,
		BiCompression: win.BI_RGB,
	}

	var bits unsafe.Pointer
	hbmp := win.CreateDIBSection(c.screenDC, &bi, win.DIB_RGB_COLORS, &bits, 0, 0)
	if hbmp == 0 || bits == nil {
		return errors.New("创建 DIB 位图失败")
	}
	c.oldObj = win.SelectObject(c.memDC, win.HGDIOBJ(hbmp))
	if c.oldObj == 0 {
		win.DeleteObject(win.HGDIOBJ(hbmp))
		return errors.New("选择位图失败")
	}
	c.hbmp = hbmp
	c.bits = bits
	c.w, c.h = w, h

	need := w * h * 4
	if cap(c.buf) < need {
		c.buf = make([]byte, need)
	} else {
		c.buf = c.buf[:need]
	}
	return nil
}

func scaleSize(w, h, maxWidth int) (int, int) {
	if maxWidth <= 0 || w <= maxWidth {
		return w, h
	}
	nw := maxWidth
	nh := h * maxWidth / w
	if nh < 1 {
		nh = 1
	}
	return nw, nh
}

// scaleImageDownCopy shrinks a frame with nearest-neighbour sampling into a new
// buffer. It is only used when the viewer asked for a smaller width than the
// captured output.
func scaleImageDownCopy(img *session.Image, maxWidth int) *session.Image {
	if img == nil || img.Width <= maxWidth || maxWidth <= 0 {
		return img
	}
	nw := maxWidth
	nh := img.Height * maxWidth / img.Width
	if nh < 1 {
		nh = 1
	}
	out := make([]byte, nw*nh*4)
	for y := 0; y < nh; y++ {
		sy := y * img.Height / nh
		row := sy * img.Width * 4
		dst := y * nw * 4
		for x := 0; x < nw; x++ {
			sx := x * img.Width / nw
			src := row + sx*4
			copy(out[dst+x*4:dst+x*4+4], img.BGRA[src:src+4])
		}
	}
	return &session.Image{Width: nw, Height: nh, Stride: nw * 4, BGRA: out}
}

func init() {
	// Make sure a missing export on very old systems produces a clear error
	// instead of a silent failure later.
	if err := modGdi32.Load(); err != nil {
		panic(fmt.Sprintf("加载 gdi32.dll 失败: %v", err))
	}
}

// isTransientCreateError tells a duplicator that cannot be created right now
// (secure desktop, display mode change, output momentarily missing) from one
// that will never work on this machine.
func isTransientCreateError(msg string) bool {
	m := strings.ToLower(msg)
	return strings.Contains(m, "access denied") || strings.Contains(m, "secure desktop") ||
		strings.Contains(m, "display output not found") || strings.Contains(m, "no valid desktop rectangle")
}
