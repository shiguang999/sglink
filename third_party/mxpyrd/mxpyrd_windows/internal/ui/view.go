//go:build windows

package ui

import (
	"errors"
	"fmt"
	"math"
	"os"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unsafe"

	"github.com/lxn/walk"
	"github.com/lxn/win"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/session"
)

const (
	idcArrow = 32512
	idcWait  = 32514
	idcCross = 32515
	idcIBeam = 32513
	idcHand  = 32649
)

// screenView is the widget that displays the remote desktop. It keeps its own
// copy of the latest frame so the network goroutine can reuse its buffers, and
// it paints through a persistent offscreen buffer so partial updates never
// flicker.
type screenView struct {
	*walk.CustomWidget

	mu sync.Mutex
	// frame is what paint draws; pending receives the newest picture from
	// the network goroutine. paint swaps them, so the slow GDI stretch runs
	// without the lock and never stalls the network reader.
	frame   *session.Bitmap
	pending *session.Bitmap
	hasNew  bool
	// While frames keep arriving (lastFrame recent) paint uses the fast
	// filter; a smooth repaint follows once the picture settles.
	lastFrame time.Time
	settleGen uint64
	dest      walk.Rectangle
	status    string
	// banner is drawn over the last picture while the host reports that it
	// cannot show its desktop (v1.19.1); screenNote is that text.
	banner      string
	screenNote  string
	bannerBrush *walk.SolidColorBrush

	onMove   func(nx, ny int)
	onButton func(button int, down bool, nx, ny int)
	onWheel  func(delta int)
	onSize   func(w, h int)

	// Remote cursor network state.
	cursorNX, cursorNY int
	cursorShape        session.CursorShape

	background *walk.SolidColorBrush

	// v1.28: graphics-card drawing. gpu draws the picture on its own child
	// window; while gpuOn the paint below only lays it out. gpuW x gpuH is
	// the remote picture size.
	gpu        *platform.GPUPresenter
	gpuOn      bool
	gpuW, gpuH int

	backDC       win.HDC
	backBmp      win.HBITMAP
	backOld      win.HGDIOBJ
	backBits     unsafe.Pointer
	backW, backH int
	backFresh    bool
	fullPaint    bool

	// drawMode steps down when drawing fails on this machine (v1.22.3, old
	// Intel drivers left the picture white): 0 = back buffer compatible with
	// the window, 1 = back buffer as a DIB section (GDI draws it in software),
	// 2 = DIB section scaled by our own code, then BitBlt (no StretchDIBits
	// at all, v1.23), 3 = straight into the window. The first full paints
	// after each step are checked (verifyLeft).
	drawMode   int
	verifyLeft int
	drawNoted  bool
	// v1.24: a failure is often momentary (the host's screen switching off,
	// the window being resized), so the normal method is tried again a
	// little later instead of keeping the fallback for the whole session.
	drawRetryAt time.Time
	drawRetries int
	// drawRetriedAt is when the normal method was last tried again; a
	// failure right after it means the failure is not momentary.
	drawRetriedAt time.Time
	onLog         func(string)
}

func newScreenView(parent walk.Container) (*screenView, error) {
	v := &screenView{status: "等待连接…", verifyLeft: 3, cursorShape: session.CursorHidden}
	if stretchBroken.Load() {
		v.drawMode = 2
		v.drawRetries = drawMaxRetries
	}

	brush, err := walk.NewSolidColorBrush(walk.RGB(20, 20, 20))
	if err != nil {
		return nil, err
	}
	v.background = brush

	cw, err := walk.NewCustomWidgetPixels(parent, 0, v.paint)
	if err != nil {
		brush.Dispose()
		return nil, err
	}
	v.CustomWidget = cw
	// We paint the background ourselves and never want Windows to erase the
	// control with its white class brush before every update (that was the
	// source of the flashing while the remote cursor moved).
	cw.SetPaintMode(walk.PaintNoErase)

	cw.MouseDown().Attach(v.handleMouseDown)
	cw.MouseMove().Attach(v.handleMouseMove)
	cw.MouseUp().Attach(v.handleMouseUp)
	cw.MouseWheel().Attach(v.handleMouseWheel)

	return v, nil
}

// Dispose releases the offscreen buffer in addition to the widget resources.
func (v *screenView) Dispose() {
	if v.gpu != nil {
		v.gpu.Close()
		v.gpu = nil
	}
	v.mu.Lock()
	v.releaseBack()
	if v.bannerBrush != nil {
		v.bannerBrush.Dispose()
		v.bannerBrush = nil
	}
	v.mu.Unlock()
	v.CustomWidget.Dispose()
}

func (v *screenView) paint(canvas *walk.Canvas, update walk.Rectangle) (err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("绘制远程画面失败: %v", r)
		}
	}()

	bounds := v.ClientBoundsPixels()

	if v.gpu != nil {
		v.mu.Lock()
		on := v.gpuOn && v.banner == ""
		gw, gh := v.gpuW, v.gpuH
		var dest walk.Rectangle
		if on {
			dest = destFor(bounds, gw, gh)
			v.dest = dest
		}
		v.mu.Unlock()
		if on {
			if err := canvas.FillRectanglePixels(v.background, bounds); err != nil {
				return err
			}
			v.gpu.Show(dest.X, dest.Y, dest.Width, dest.Height)
			return nil
		}
		v.gpu.Hide()
	}

	v.mu.Lock()
	if v.hasNew {
		v.frame, v.pending = v.pending, v.frame
		v.hasNew = false
	}
	frame := v.frame
	if frame == nil {
		defer v.mu.Unlock()
		if ferr := canvas.FillRectanglePixels(v.background, bounds); ferr != nil {
			return ferr
		}
		status := v.status
		if status == "" {
			status = "等待连接…"
		}
		if head, rest, ok := strings.Cut(status, "："); ok && rest != "" {
			// A long explanation: the headline on the centre line, the rest
			// wrapped below it.
			mid := bounds.Y + bounds.Height/2
			lh := v.lineHeight()
			top := walk.Rectangle{X: bounds.X + 16, Y: mid - lh - 4, Width: bounds.Width - 32, Height: lh + 4}
			if err := canvas.DrawTextPixels(head, v.Font(), walk.RGB(230, 230, 230), top,
				walk.TextCenter|walk.TextSingleLine|walk.TextEndEllipsis); err != nil {
				return err
			}
			below := walk.Rectangle{X: bounds.X + 24, Y: mid + 4, Width: bounds.Width - 48, Height: bounds.Height/2 - 8}
			return canvas.DrawTextPixels(rest, v.Font(), walk.RGB(170, 170, 170), below,
				walk.TextCenter|walk.TextWordbreak)
		}
		return canvas.DrawTextPixels(status, v.Font(), walk.RGB(190, 190, 190), bounds,
			walk.TextCenter|walk.TextVCenter|walk.TextSingleLine)
	}

	dest := destFor(bounds, frame.Width, frame.Height)
	v.dest = dest
	full := v.backFresh || v.fullPaint
	v.fullPaint = false
	v.mu.Unlock()
	// From here on only the UI thread touches frame and the back buffer;
	// the network goroutine writes into v.pending.

	if v.drawMode > 0 && !v.drawRetryAt.IsZero() && time.Now().After(v.drawRetryAt) {
		v.drawRetryAt = time.Time{}
		v.drawRetries++
		v.drawRetriedAt = time.Now()
		v.drawMode = 0
		v.releaseBack()
		v.verifyLeft = 3
		full = true
		v.log("画面绘制：重新使用正常绘制方式")
	}

	if v.drawMode >= 3 {
		platform.FillBlack(canvas.HDC(), bounds.X, bounds.Y, bounds.Width, bounds.Height)
		if derr := platform.StretchBitmapMode(canvas.HDC(), dest.X, dest.Y, dest.Width, dest.Height, frame, false); derr != nil {
			v.noteDraw("画面绘制仍然失败：" + derr.Error())
		}
		v.drawCursorLocal(canvas, dest, frame.Width, frame.Height)
		v.drawBanner(canvas, dest)
		return nil
	}

	if berr := v.ensureBack(canvas.HDC(), bounds.Width, bounds.Height); berr != nil {
		// Keep working even if the offscreen buffer cannot be created; this
		// path may flash but never loses the picture.
		if ferr := canvas.FillRectanglePixels(v.background, bounds); ferr != nil {
			return ferr
		}
		return platform.StretchBitmapMode(canvas.HDC(), dest.X, dest.Y, dest.Width, dest.Height, frame, true)
	}

	ux, uy, uw, uh := update.X, update.Y, update.Width, update.Height
	if full || v.backFresh {
		// A fresh buffer is uninitialized and a full frame may have arrived
		// before the widget was laid out; paint and blit everything once.
		ux, uy, uw, uh = bounds.X, bounds.Y, bounds.Width, bounds.Height
	}
	if uw <= 0 || uh <= 0 {
		ux, uy, uw, uh = 0, 0, bounds.Width, bounds.Height
	}
	if ux < 0 {
		uw += ux
		ux = 0
	}
	if uy < 0 {
		uh += uy
		uy = 0
	}
	if ux+uw > bounds.Width {
		uw = bounds.Width - ux
	}
	if uy+uh > bounds.Height {
		uh = bounds.Height - uy
	}
	if uw <= 0 || uh <= 0 {
		return nil
	}

	// Repaint only the invalidated part of the offscreen buffer; everything
	// else already holds the correct pixels from earlier frames.
	saved := win.SaveDC(v.backDC)
	win.IntersectClipRect(v.backDC, int32(ux), int32(uy), int32(ux+uw), int32(uy+uh))
	var drawErr error
	if v.drawMode == 2 {
		platform.ScaleInto(v.backBits, v.backW, v.backH, dest.X, dest.Y, dest.Width, dest.Height, frame)
		win.GdiFlush()
	} else {
		platform.FillBlack(v.backDC, ux, uy, uw, uh)
		drawErr = platform.StretchBitmapMode(v.backDC, dest.X, dest.Y, dest.Width, dest.Height, frame, true)
	}
	if drawErr == nil && v.drawMode < 2 && os.Getenv("MXPYRD_FAKE_DRAW") == "fail" {
		drawErr = errors.New("模拟绘制失败（MXPYRD_FAKE_DRAW）")
	}
	win.RestoreDC(v.backDC, saved)
	if drawErr != nil {
		v.stretchFailed(frame, dest)
		v.degrade(drawErr.Error())
		return nil
	}

	if !win.BitBlt(canvas.HDC(), int32(ux), int32(uy), int32(uw), int32(uh), v.backDC, int32(ux), int32(uy), win.SRCCOPY) {
		v.degrade("复制到窗口失败 (BitBlt)")
		return nil
	}
	wasFull := ux == 0 && uy == 0 && uw == bounds.Width && uh == bounds.Height
	v.backFresh = false
	if wasFull && v.verifyLeft > 0 {
		v.verifyLeft--
		if v.backLooksBlank(dest, frame) {
			v.degrade("画好的画面是一整块纯色，但收到的画面不是")
			return nil
		}
	}

	// Draw the remote cursor on top of the freshly blitted content.
	v.drawCursorLocal(canvas, dest, frame.Width, frame.Height)
	v.drawBanner(canvas, dest)
	return nil
}

// degrade moves to the next drawing method after a failure (UI thread).
func (v *screenView) degrade(why string) {
	if v.drawMode >= 3 {
		v.noteDraw("画面绘制仍然失败：" + why)
		return
	}
	v.drawMode++
	v.releaseBack()
	v.verifyLeft = 3
	if !v.drawRetriedAt.IsZero() && time.Since(v.drawRetriedAt) < drawRetryFailFast {
		// Failed again as soon as it was retried: this machine cannot use
		// the normal method; keep the fallback without further retries.
		v.drawRetries = drawMaxRetries
		v.drawRetriedAt = time.Time{}
		stretchBroken.Store(true)
		v.log("画面绘制：重试后仍立即失败，本次运行不再重试，直接使用自己缩放画面")
	}
	if v.drawRetries < drawMaxRetries {
		v.drawRetryAt = time.Now().Add(drawRetryDelay)
	}
	how := "内存位图（软件绘制）"
	switch v.drawMode {
	case 2:
		how = "自己缩放画面（不用 StretchDIBits）"
	case 3:
		how = "直接绘制到窗口"
	}
	v.log(fmt.Sprintf("画面绘制：%s，改用%s", why, how))
	v.mu.Lock()
	v.fullPaint = true
	v.mu.Unlock()
	v.Invalidate()
}

// drawRetryDelay / drawMaxRetries: when the normal drawing method is tried
// again after a failure, and how many times per view.
const (
	drawRetryDelay    = 5 * time.Second
	drawMaxRetries    = 3
	drawRetryFailFast = 2 * time.Second
)

// stretchBroken: StretchDIBits keeps failing on this computer (it failed
// again right after a retry), so new pictures start with our own scaler.
var stretchBroken atomic.Bool

// stretchTestOnce runs the drawing self-test at most once per process.
var stretchTestOnce sync.Once

// stretchFailed runs the hidden drawing self-test the first time
// StretchDIBits fails and logs which combinations work (UI thread).
func (v *screenView) stretchFailed(frame *session.Bitmap, dest walk.Rectangle) {
	stretchTestOnce.Do(func() {
		hdc := win.GetDC(v.Handle())
		if hdc == 0 {
			return
		}
		defer win.ReleaseDC(v.Handle(), hdc)
		report, _ := platform.StretchSelfTest(hdc, dest.Width, dest.Height, frame)
		v.log("画面绘制自检（不影响显示）：" + report)
	})
}

func (v *screenView) noteDraw(s string) {
	if v.drawNoted {
		return
	}
	v.drawNoted = true
	v.log(s)
}

func (v *screenView) log(s string) {
	if v.onLog != nil {
		v.onLog(s)
	}
}

// backLooksBlank samples a 3x3 grid of the drawn picture: true when the back
// buffer is one flat colour there while the frame itself is not, i.e. the
// driver accepted the drawing call but drew nothing.
func (v *screenView) backLooksBlank(dest walk.Rectangle, f *session.Bitmap) bool {
	if v.backDC == 0 || f == nil || dest.Width < 8 || dest.Height < 8 {
		return false
	}
	var back, src [9][3]int
	n := 0
	for i := 1; i <= 3; i++ {
		for j := 1; j <= 3; j++ {
			x := dest.X + dest.Width*i/4
			y := dest.Y + dest.Height*j/4
			r, g, b, ok := platform.GetPixel(v.backDC, x, y)
			if !ok {
				return false
			}
			sx := (x - dest.X) * f.Width / dest.Width
			sy := (y - dest.Y) * f.Height / dest.Height
			o := (sy*f.Width + sx) * 4
			if o < 0 || o+3 >= len(f.BGRA) {
				return false
			}
			back[n] = [3]int{int(r), int(g), int(b)}
			src[n] = [3]int{int(f.BGRA[o+2]), int(f.BGRA[o+1]), int(f.BGRA[o])}
			n++
		}
	}
	return flatColour(back, 2) && !flatColour(src, 40)
}

func flatColour(p [9][3]int, tol int) bool {
	for k := 1; k < len(p); k++ {
		for c := 0; c < 3; c++ {
			d := p[k][c] - p[0][c]
			if d > tol || d < -tol {
				return false
			}
		}
	}
	return true
}

// lineHeight is the height of one line of the view's font in pixels.
func (v *screenView) lineHeight() int {
	h := 16
	if f := v.Font(); f != nil {
		if px := int(f.PointSize()) * v.DPI() / 72; px > 0 {
			h = px + px/3
		}
	}
	return h
}

// drawBanner paints the host's screen note over the top of the picture, so
// the last frame stays visible underneath.
func (v *screenView) drawBanner(canvas *walk.Canvas, dest walk.Rectangle) {
	v.mu.Lock()
	text := v.banner
	v.mu.Unlock()
	if text == "" || dest.Width <= 0 {
		return
	}
	if v.bannerBrush == nil {
		b, err := walk.NewSolidColorBrush(walk.RGB(40, 40, 40))
		if err != nil {
			return
		}
		v.bannerBrush = b
	}
	lh := v.lineHeight()
	band := walk.Rectangle{X: dest.X, Y: dest.Y, Width: dest.Width, Height: lh*2 + 12}
	if band.Height > dest.Height {
		band.Height = dest.Height
	}
	_ = canvas.FillRectanglePixels(v.bannerBrush, band)
	inner := walk.Rectangle{X: band.X + 12, Y: band.Y + 6, Width: band.Width - 24, Height: band.Height - 12}
	_ = canvas.DrawTextPixels(text, v.Font(), walk.RGB(255, 214, 102), inner,
		walk.TextCenter|walk.TextWordbreak|walk.TextEndEllipsis)
}

// setScreenState shows the host's explanation (empty when the host is fine):
// as the centre text before the first picture, as a banner over the last
// picture afterwards. Must be called on the UI thread.
func (v *screenView) setScreenState(text string) {
	v.mu.Lock()
	hasFrame := v.frame != nil || v.hasNew
	changed := false
	if !hasFrame {
		want := text
		if want == "" {
			want = "正在接收画面…"
		}
		// Only replace the receiving / screen-state texts, never
		// 「正在连接…」 or an error.
		if v.status != want && (v.status == "正在接收画面…" || v.status == v.screenNote) {
			v.status = want
			changed = true
		}
	}
	if v.banner != text {
		v.banner = text
		v.fullPaint = true
		changed = true
	}
	v.screenNote = text
	v.mu.Unlock()
	if changed {
		win.InvalidateRect(v.Handle(), nil, false)
	}
}

// drawCursorLocal paints the remote cursor (position only, standard shape)
// at its scaled destination. The shape is approximated with the matching
// standard Windows cursor so no per-cursor bitmap transfer is needed.
func (v *screenView) drawCursorLocal(canvas *walk.Canvas, dest walk.Rectangle, frameW, frameH int) {
	if v.cursorShape == session.CursorHidden || dest.Width <= 0 || dest.Height <= 0 {
		return
	}
	if frameW <= 0 || frameH <= 0 {
		return
	}
	// Normalized coords were over the frame, so map to the destination.
	cx := dest.X + int(v.cursorNX)*dest.Width/frameW
	cy := dest.Y + int(v.cursorNY)*dest.Height/frameH

	hcur := win.HICON(standardCursor(v.cursorShape))
	if hcur == 0 {
		hcur = win.HICON(win.LoadCursor(0, makeIntResource2(idcArrow)))
	}
	// The arrow hotspot is roughly (1,1); the other shapes are centered.
	size := int(win.GetSystemMetrics(win.SM_CXCURSOR))
	if size < 16 {
		size = 16
	}
	switch v.cursorShape {
	case session.CursorArrow:
		// hotspot at top-left
		win.DrawIconEx(canvas.HDC(), int32(cx), int32(cy), hcur, int32(size), int32(size), 0, 0, win.DI_NORMAL)
	default:
		// center other shapes on the target point
		win.DrawIconEx(canvas.HDC(), int32(cx-size/2), int32(cy-size/2), hcur, int32(size), int32(size), 0, 0, win.DI_NORMAL)
	}
}

func standardCursor(shape session.CursorShape) win.HCURSOR {
	switch shape {
	case session.CursorWait:
		return win.LoadCursor(0, makeIntResource2(idcWait))
	case session.CursorCross:
		return win.LoadCursor(0, makeIntResource2(idcCross))
	case session.CursorIBeam:
		return win.LoadCursor(0, makeIntResource2(idcIBeam))
	case session.CursorHand:
		return win.LoadCursor(0, makeIntResource2(idcHand))
	default:
		return win.LoadCursor(0, makeIntResource2(idcArrow))
	}
}

// makeIntResource2 builds a resource-name pointer from a numeric resource id
// for the ui package (the platform package has its own copy).
func makeIntResource2(id uintptr) *uint16 {
	p := id
	return (*uint16)(*(*unsafe.Pointer)(unsafe.Pointer(&p)))
}

func destFor(bounds walk.Rectangle, frameW, frameH int) walk.Rectangle {
	if frameW <= 0 || frameH <= 0 {
		return walk.Rectangle{}
	}
	scale := math.Min(float64(bounds.Width)/float64(frameW), float64(bounds.Height)/float64(frameH))
	dw := int(math.Round(float64(frameW) * scale))
	dh := int(math.Round(float64(frameH) * scale))
	if dw < 1 {
		dw = 1
	}
	if dh < 1 {
		dh = 1
	}
	return walk.Rectangle{
		X:      bounds.X + (bounds.Width-dw)/2,
		Y:      bounds.Y + (bounds.Height-dh)/2,
		Width:  dw,
		Height: dh,
	}
}

func (v *screenView) ensureBack(hdc win.HDC, w, h int) error {
	if w <= 0 || h <= 0 {
		return errors.New("无效的客户区尺寸")
	}
	if v.backDC != 0 && v.backW == w && v.backH == h {
		return nil
	}
	v.releaseBack()

	dc := win.CreateCompatibleDC(hdc)
	if dc == 0 {
		return errors.New("创建后备 DC 失败")
	}
	var bmp win.HBITMAP
	if v.drawMode >= 1 {
		bmp, v.backBits = platform.CreateDIB32Bits(hdc, w, h)
	} else {
		bmp = win.CreateCompatibleBitmap(hdc, int32(w), int32(h))
	}
	if bmp == 0 {
		win.DeleteDC(dc)
		return errors.New("创建后备位图失败")
	}
	old := win.SelectObject(dc, win.HGDIOBJ(bmp))
	if old == 0 {
		win.DeleteObject(win.HGDIOBJ(bmp))
		win.DeleteDC(dc)
		return errors.New("选择后备位图失败")
	}

	v.backDC = dc
	v.backBmp = bmp
	v.backOld = old
	v.backW, v.backH = w, h
	v.backFresh = true
	return nil
}

func (v *screenView) releaseBack() {
	if v.backDC == 0 {
		return
	}
	if v.backBmp != 0 {
		win.SelectObject(v.backDC, v.backOld)
		win.DeleteObject(win.HGDIOBJ(v.backBmp))
		v.backBmp = 0
	}
	win.DeleteDC(v.backDC)
	v.backDC = 0
	v.backBits = nil
	v.backW, v.backH = 0, 0
}

// settleDelay is how long without a new frame before the picture is
// repainted with the smooth (HALFTONE) filter.
const settleDelay = 250 * time.Millisecond

// setFrame copies a decoded frame and repaints only the dirty regions. A nil
// dirty slice means the whole frame changed (initial frame, quality switch).
// It runs on the network goroutine and holds the lock only for the copy.
func (v *screenView) setFrame(b *session.Bitmap, dirty []session.DirtyRect) {
	if b == nil || b.Width <= 0 || b.Height <= 0 {
		return
	}
	if v.gpu != nil {
		if v.gpu.Active() {
			// Already on the screen through the graphics card (v1.28): only
			// the layout may need a repaint.
			v.mu.Lock()
			changed := !v.gpuOn || v.gpuW != b.Width || v.gpuH != b.Height
			sized := v.gpuW != b.Width || v.gpuH != b.Height
			v.gpuOn, v.gpuW, v.gpuH = true, b.Width, b.Height
			v.lastFrame = time.Now()
			v.mu.Unlock()
			if sized && v.onSize != nil {
				v.onSize(b.Width, b.Height)
			}
			if changed {
				win.InvalidateRect(v.Handle(), nil, false)
			}
			return
		}
		v.mu.Lock()
		was := v.gpuOn
		v.gpuOn = false
		v.mu.Unlock()
		if was {
			win.InvalidateRect(v.Handle(), nil, false)
		}
	}

	v.mu.Lock()
	cur := v.frame
	if v.hasNew {
		cur = v.pending
	}
	sizeChanged := cur == nil || cur.Width != b.Width || cur.Height != b.Height
	if v.pending == nil || v.pending.Width != b.Width || v.pending.Height != b.Height {
		v.pending = &session.Bitmap{
			Width:  b.Width,
			Height: b.Height,
			BGRA:   make([]byte, b.Width*b.Height*4),
		}
	}
	copy(v.pending.BGRA, b.BGRA)
	// Two updates between paints are fine: the regions of the first stay
	// in the window's update region and this copy holds the full picture.
	v.hasNew = true
	v.lastFrame = time.Now()
	v.settleGen++
	gen := v.settleGen
	dest := v.dest
	if sizeChanged || dirty == nil || dest.Width <= 0 || dest.Height <= 0 {
		v.fullPaint = true
	}
	v.mu.Unlock()

	if sizeChanged && v.onSize != nil {
		v.onSize(b.Width, b.Height)
	}

	// Once the picture stops changing, repaint it once with the smooth
	// filter (only matters when it is scaled).
	time.AfterFunc(settleDelay+20*time.Millisecond, func() {
		v.mu.Lock()
		same := v.settleGen == gen && v.frame != nil
		if same {
			v.fullPaint = true
		}
		v.mu.Unlock()
		if same && !v.IsDisposed() {
			win.InvalidateRect(v.Handle(), nil, false)
		}
	})

	if sizeChanged || dirty == nil || dest.Width <= 0 || dest.Height <= 0 {
		win.InvalidateRect(v.Handle(), nil, false)
		return
	}

	for _, d := range dirty {
		if d.W <= 0 || d.H <= 0 {
			continue
		}
		x0 := dest.X + d.X*dest.Width/b.Width
		y0 := dest.Y + d.Y*dest.Height/b.Height
		x1 := dest.X + (d.X+d.W)*dest.Width/b.Width
		y1 := dest.Y + (d.Y+d.H)*dest.Height/b.Height
		if x1 <= x0 {
			x1 = x0 + 1
		}
		if y1 <= y0 {
			y1 = y0 + 1
		}
		r := win.RECT{
			Left:   int32(x0),
			Top:    int32(y0),
			Right:  int32(x1),
			Bottom: int32(y1),
		}
		win.InvalidateRect(v.Handle(), &r, false)
	}
}

// setCursor updates the remotely-reported cursor position and shape and
// invalidates the (small) region where it is drawn. Must be called on the UI
// thread.
func (v *screenView) setCursor(c session.CursorEvent) {
	v.mu.Lock()
	oldX, oldY := v.cursorNX, v.cursorNY
	v.cursorNX, v.cursorNY = int(c.NX), int(c.NY)
	v.cursorShape = c.Shape
	cur := v.cursorShape
	if v.frame != nil {
		v.fullPaint = true
	}
	// Keep a cheap full invalidate; cursor moves are infrequent relative to
	// video frames and this avoids stale cursor artifacts in the offscreen
	// buffer path.
	changed := oldX != int(c.NX) || oldY != int(c.NY) || cur == session.CursorHidden
	v.mu.Unlock()

	if changed {
		win.InvalidateRect(v.Handle(), nil, false)
	}
}

func (v *screenView) clear(status string) {
	v.mu.Lock()
	v.gpuOn = false
	v.frame = nil
	v.pending = nil
	v.hasNew = false
	v.settleGen++
	v.dest = walk.Rectangle{}
	v.status = status
	v.banner, v.screenNote = "", ""
	v.cursorShape = session.CursorHidden
	v.fullPaint = true
	v.mu.Unlock()
	win.InvalidateRect(v.Handle(), nil, false)
}

func (v *screenView) setStatus(status string) {
	v.mu.Lock()
	v.status = status
	v.mu.Unlock()
	win.InvalidateRect(v.Handle(), nil, false)
}

func (v *screenView) remoteCoords(x, y int) (int, int, bool) {
	v.mu.Lock()
	d := v.dest
	v.mu.Unlock()

	if d.Width <= 0 || d.Height <= 0 {
		return 0, 0, false
	}

	if x < d.X {
		x = d.X
	} else if x >= d.X+d.Width {
		x = d.X + d.Width - 1
	}
	if y < d.Y {
		y = d.Y
	} else if y >= d.Y+d.Height {
		y = d.Y + d.Height - 1
	}

	nx := 0
	if d.Width > 1 {
		nx = (x - d.X) * 65535 / (d.Width - 1)
	}
	ny := 0
	if d.Height > 1 {
		ny = (y - d.Y) * 65535 / (d.Height - 1)
	}
	return nx, ny, true
}

func (v *screenView) handleMouseMove(x, y int, _ walk.MouseButton) {
	if v.onMove == nil {
		return
	}
	if nx, ny, ok := v.remoteCoords(x, y); ok {
		v.onMove(nx, ny)
	}
}

func (v *screenView) handleMouseDown(x, y int, button walk.MouseButton) {
	if v.onButton == nil {
		return
	}
	nx, ny, ok := v.remoteCoords(x, y)
	if !ok {
		return
	}
	win.SetCapture(v.Handle())
	v.onButton(buttonIndex(button), true, nx, ny)
}

func (v *screenView) handleMouseUp(x, y int, button walk.MouseButton) {
	win.ReleaseCapture()
	if v.onButton == nil {
		return
	}
	nx, ny, ok := v.remoteCoords(x, y)
	if !ok {
		return
	}
	v.onButton(buttonIndex(button), false, nx, ny)
}

func (v *screenView) handleMouseWheel(_, _ int, button walk.MouseButton) {
	delta := walk.MouseWheelEventDelta(button)
	if delta == 0 || v.onWheel == nil {
		return
	}
	v.onWheel(delta)
}

func buttonIndex(button walk.MouseButton) int {
	switch button {
	case walk.RightButton:
		return 1
	case walk.MiddleButton:
		return 2
	default:
		return 0
	}
}
