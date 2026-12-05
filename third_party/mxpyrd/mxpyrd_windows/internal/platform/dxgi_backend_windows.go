//go:build windows && cgo

package platform

import (
	"fmt"
	"sync"
	"time"

	"mxpyrd/internal/platform/dxgishim"
	"mxpyrd/internal/session"
)

func init() {
	newDXGISource = newDXGI
}

// dxgiCapturer streams one display output through Desktop Duplication. It maps
// the GDI monitor indices (the ones reported to the viewer) onto DXGI outputs
// by comparing desktop rectangles, so the "屏幕" selector keeps working.
type dxgiCapturer struct {
	mu       sync.Mutex
	dup      *dxgishim.Dup
	output   int   // output currently duplicated, -1 when none
	mapTo    []int // monitor index -> output index (-1 = unavailable)
	monitors []session.Monitor
	buf      []byte
	dirty    []dxgishim.Rect
	// firstFrames counts how many whole frames still have to be sent after
	// (re)creating the duplicator, so the viewer never keeps a black frame.
	firstFrames int
	// needFirst is true until the first frame arrives after opening. Only that
	// acquire may block; every later one stays non-blocking so an idle desktop
	// never delays the next update.
	needFirst bool
	// dirtyOK turns false when the driver cannot report dirty rectangles; the
	// host then diffs frames on the CPU like the GDI backend does.
	dirtyOK bool
	// slowFrames counts consecutive captures that took too long, which means
	// the duplication is running on a software path.
	slowFrames int
	closed     bool
	// retryAt blocks re-opening the duplicator until it has passed, so a
	// locked desktop does not make us retry on every single frame.
	retryAt time.Time
	// openedAt is when the duplicator was (re)created; with needFirst it
	// tells how long DXGI has stayed silent (display off, static lock
	// screen on some drivers).
	openedAt time.Time
	// gpu (v1.28): capture into a texture for a graphics-card encoder.
	gpu bool
}

func (c *dxgiCapturer) setGPU(on bool) {
	c.mu.Lock()
	c.gpu = on
	c.mu.Unlock()
}

// dxgiFirstStall is how long a fresh duplicator may stay without its first
// frame before it is rebuilt.
const dxgiFirstStall = 10 * time.Second

// firstPending reports how long the open duplicator has been waiting for its
// first frame (0 when it is not waiting or not open).
func (c *dxgiCapturer) firstPending() time.Duration {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.dup == nil || !c.needFirst || c.openedAt.IsZero() {
		return 0
	}
	return time.Since(c.openedAt)
}

func newDXGI() (dxgiSource, error) {
	if !dxgishim.Supported() {
		return nil, fmt.Errorf("需要 Windows 8 / Server 2012 或更高版本")
	}
	count := dxgishim.OutputCount()
	if count <= 0 {
		return nil, fmt.Errorf("未找到可用的显示输出")
	}

	rects := make([]dxgishim.Rect, count)
	for i := 0; i < count; i++ {
		if r, ok := dxgishim.OutputRect(i); ok {
			rects[i] = r
		}
	}

	monitors := enumerateMonitorsGDI()
	mapTo := make([]int, len(monitors))
	for i, m := range monitors {
		mapTo[i] = -1
		for oi, r := range rects {
			if int(r.Left) == m.X && int(r.Top) == m.Y &&
				r.Width() == m.Width && r.Height() == m.Height {
				mapTo[i] = oi
				break
			}
		}
	}

	return &dxgiCapturer{output: -1, mapTo: mapTo, monitors: monitors, firstFrames: 3}, nil
}

func (c *dxgiCapturer) handlesMonitor(monitor int) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return false
	}
	if !c.retryAt.IsZero() && time.Now().Before(c.retryAt) {
		return false
	}
	if monitor < 0 {
		// Desktop Duplication duplicates a single output, so "all screens"
		// normally has to be served by GDI. On a single-monitor machine the
		// virtual desktop *is* that one output, and that is the common case:
		// use DXGI there too instead of silently falling back to GDI.
		return len(c.mapTo) == 1 && c.mapTo[0] >= 0
	}
	if monitor >= len(c.mapTo) {
		return false
	}
	return c.mapTo[monitor] >= 0
}

// resolveMonitor turns the viewer's monitor index into a real output index.
// "All screens" (-1) maps to the only output when the virtual desktop consists
// of exactly one display.
func (c *dxgiCapturer) resolveMonitor(monitor int) (int, bool) {
	if monitor < 0 {
		if len(c.mapTo) == 1 && c.mapTo[0] >= 0 {
			return 0, true
		}
		return 0, false
	}
	if monitor >= len(c.mapTo) || c.mapTo[monitor] < 0 {
		return 0, false
	}
	return monitor, true
}

func (c *dxgiCapturer) Monitors() []session.Monitor {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]session.Monitor(nil), c.monitors...)
}

func (c *dxgiCapturer) Close() {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return
	}
	c.closed = true
	c.closeLocked()
}

func (c *dxgiCapturer) closeLocked() {
	if c.dup != nil {
		c.dup.Close()
		c.dup = nil
	}
	c.output = -1
	c.firstFrames = 3
	c.needFirst = true
}

func (c *dxgiCapturer) openLocked(output int) error {
	c.closeLocked()
	dup, err := dxgishim.Create(output)
	if err != nil {
		if isTransientCreateError(err.Error()) {
			// The secure desktop (lock screen, UAC) or a mode switch is in
			// progress. Before v1.19.1 this dropped DXGI for the rest of the
			// session, so after unlocking the picture stayed on GDI.
			c.retryAt = time.Now().Add(time.Second)
			return fmt.Errorf("%w: %v", errDXGILost, err)
		}
		return fmt.Errorf("%w: %v", errDXGIUnavailable, err)
	}
	c.openedAt = time.Now()
	c.dup = dup
	c.output = output
	c.firstFrames = 3
	c.needFirst = true
	c.dirtyOK = true
	c.slowFrames = 0
	c.retryAt = time.Time{}
	return nil
}

func (c *dxgiCapturer) captureDirty(maxWidth, monitor int) (*session.Image, []session.DirtyRect, bool, error) {
	c.mu.Lock()
	defer c.mu.Unlock()

	if c.closed {
		return nil, nil, false, errDXGIUnavailable
	}
	monitor, ok := c.resolveMonitor(monitor)
	if !ok {
		return nil, nil, false, errDXGIUnavailable
	}

	want := c.mapTo[monitor]
	if c.dup == nil || c.output != want {
		if err := c.openLocked(want); err != nil {
			return nil, nil, false, err
		}
	}

	w, h := c.dup.Size()
	if w <= 0 || h <= 0 {
		c.closeLocked()
		return nil, nil, false, errDXGIUnavailable
	}

	need := w * h * 4
	if cap(c.buf) < need {
		c.buf = make([]byte, need)
	}
	c.buf = c.buf[:need]
	if len(c.dirty) < 512 {
		c.dirty = make([]dxgishim.Rect, 512)
	}

	// v1.28: texture frames only at full size with working dirty
	// rectangles (scaling and CPU diffing need the pixels).
	gpuFrame := c.gpu && c.dirtyOK && (maxWidth <= 0 || w <= maxWidth)
	c.dup.SetGPU(gpuFrame)
	captureStart := time.Now()
	code, fw, fh, n := c.dup.Capture(c.buf, w*4, c.captureTimeout(), c.dirty)
	if code == dxgishim.Frame {
		// A normal 1080p duplication takes a few milliseconds. Consistently slow
		// captures mean the driver is compositing in software (seen on basic /
		// virtual display adapters), where GDI is much cheaper.
		if time.Since(captureStart) > 30*time.Millisecond {
			c.slowFrames++
			if c.slowFrames >= 8 {
				c.closeLocked()
				return nil, nil, false, errDXGIUnavailable
			}
		} else {
			c.slowFrames = 0
		}
	}
	switch code {
	case dxgishim.Idle:
		if c.needFirst && time.Since(c.openedAt) >= dxgiFirstStall {
			// Still no first frame: rebuild the duplication (some drivers
			// only deliver frames again after the display came back on).
			c.closeLocked()
			c.retryAt = time.Now().Add(time.Second)
			return nil, nil, false, errDXGILost
		}
		// No new desktop frame; the host treats this as an idle tick.
		return nil, nil, true, nil
	case dxgishim.Lost:
		// Typically the secure desktop (lock screen / UAC) took over. Keep the
		// backend alive and retry shortly: when the user unlocks, DXGI must
		// resume automatically instead of staying on the GDI fallback.
		c.closeLocked()
		c.retryAt = time.Now().Add(time.Second)
		return nil, nil, false, errDXGILost
	case dxgishim.Error:
		c.closeLocked()
		c.retryAt = time.Now().Add(2 * time.Second)
		return nil, nil, false, errDXGIUnavailable
	}
	if fw <= 0 || fh <= 0 {
		return nil, nil, false, errDXGIUnavailable
	}

	c.needFirst = false
	img := &session.Image{Width: fw, Height: fh, Stride: fw * 4, BGRA: c.buf}
	if gpuFrame {
		if tex, dev := c.dup.GPUTexture(); tex != 0 && n >= 0 {
			img = &session.Image{Width: fw, Height: fh, GPUTex: tex, GPUDev: dev}
		} else {
			// Not available after all: the next frame is read back.
			c.gpu = false
		}
	}

	if n < 0 {
		// The driver cannot report dirty rectangles reliably (some virtual and
		// basic display adapters, e.g. Server 2012 VMs). Fall back to CPU
		// diffing instead of sending a whole frame on every tick.
		c.dirtyOK = false
	}
	if !c.dirtyOK {
		if c.firstFrames > 0 {
			// Send one more full frame so the host's differ buffer matches the
			// current picture, then let it diff frames itself.
			c.firstFrames--
			rects := []session.DirtyRect{{X: 0, Y: 0, W: fw, H: fh}}
			if maxWidth > 0 && fw > maxWidth {
				scaled := scaleImageDownCopy(img, maxWidth)
				rects[0] = scaleRect(rects[0], fw, fh, scaled.Width, scaled.Height)
				return scaled, rects, true, nil
			}
			return img, rects, true, nil
		}
		if maxWidth > 0 && fw > maxWidth {
			return scaleImageDownCopy(img, maxWidth), nil, false, nil
		}
		return img, nil, false, nil
	}

	rects := make([]session.DirtyRect, 0, n+1)
	if c.firstFrames > 0 {
		// The first frames after (re)creating the duplicator can still be the
		// un-composited (black) desktop, and DXGI only reports *changed*
		// regions afterwards. Keep sending whole frames for a few ticks so the
		// viewer definitely receives a fully composed picture before we start
		// relying on incremental dirty rectangles.
		c.firstFrames--
		rects = append(rects, session.DirtyRect{X: 0, Y: 0, W: fw, H: fh})
	} else {
		for i := 0; i < n; i++ {
			r := c.dirty[i]
			x0, y0 := int(r.Left), int(r.Top)
			x1, y1 := int(r.Right), int(r.Bottom)
			if x0 < 0 {
				x0 = 0
			}
			if y0 < 0 {
				y0 = 0
			}
			if x1 > fw {
				x1 = fw
			}
			if y1 > fh {
				y1 = fh
			}
			if x1 <= x0 || y1 <= y0 {
				continue
			}
			rects = append(rects, session.DirtyRect{X: x0, Y: y0, W: x1 - x0, H: y1 - y0})
		}
	}

	if maxWidth > 0 && fw > maxWidth {
		scaled := scaleImageDownCopy(img, maxWidth)
		for i := range rects {
			rects[i] = scaleRect(rects[i], fw, fh, scaled.Width, scaled.Height)
		}
		return scaled, rects, true, nil
	}
	return img, rects, true, nil
}

// captureTimeout returns how long AcquireNextFrame may block. The first frame
// after creating the duplicator is not guaranteed to be available immediately
// (Desktop Duplication may stay silent until the desktop changes), so wait a
// little for it; afterwards stay non-blocking so the capture loop keeps its own
// frame pacing.
func (c *dxgiCapturer) captureTimeout() int {
	if c.needFirst {
		return 100
	}
	return 0
}

// scaleRect maps a dirty rectangle from the captured size to the scaled size.
func scaleRect(r session.DirtyRect, sw, sh, dw, dh int) session.DirtyRect {
	if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
		return r
	}
	x0 := r.X * dw / sw
	y0 := r.Y * dh / sh
	x1 := (r.X + r.W) * dw / sw
	y1 := (r.Y + r.H) * dh / sh
	if x1 <= x0 {
		x1 = x0 + 1
	}
	if y1 <= y0 {
		y1 = y0 + 1
	}
	return session.DirtyRect{X: x0, Y: y0, W: x1 - x0, H: y1 - y0}
}
