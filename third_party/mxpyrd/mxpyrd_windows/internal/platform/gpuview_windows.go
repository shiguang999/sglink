//go:build windows

package platform

import (
	"errors"
	"sync"
	"sync/atomic"
	"syscall"
	"unsafe"

	"github.com/lxn/win"

	"mxpyrd/internal/platform/ffcodec"
)

// GPUPresenter (v1.28) shows a remote desktop tab's picture with the
// graphics card: a child window over the picture area carries a D3D11 swap
// chain, and decoders opened through it draw each picture straight from the
// card into that window (see ffcodec.Render). The parent keeps painting
// everything else (background, status text, banners) with GDI and receives
// all mouse input: the child is transparent to hit testing.
type GPUPresenter struct {
	parent win.HWND
	hwnd   win.HWND
	render *ffcodec.Render
	// active: the newest picture was drawn through the card. Set by the
	// decoder (network goroutine), read by the view.
	active atomic.Bool
	mu     sync.Mutex
	x, y   int
	w, h   int
	shown  bool
}

const gpuViewClass = "MxpyrdGPUView"

var (
	gpuClassOnce sync.Once
	gpuClassErr  error
	gpuViews     sync.Map // win.HWND -> *GPUPresenter
)

func gpuViewProc(hwnd win.HWND, msg uint32, wp, lp uintptr) uintptr {
	switch msg {
	case win.WM_NCHITTEST:
		return ^uintptr(0) // HTTRANSPARENT: mouse goes to the parent view
	case win.WM_ERASEBKGND:
		return 1
	case win.WM_PAINT:
		var ps win.PAINTSTRUCT
		win.BeginPaint(hwnd, &ps)
		win.EndPaint(hwnd, &ps)
		if p, ok := gpuViews.Load(hwnd); ok {
			p.(*GPUPresenter).render.Redraw()
		}
		return 0
	}
	return win.DefWindowProc(hwnd, msg, wp, lp)
}

func registerGPUViewClass() error {
	gpuClassOnce.Do(func() {
		name, _ := syscall.UTF16PtrFromString(gpuViewClass)
		wc := win.WNDCLASSEX{
			CbSize:        uint32(unsafe.Sizeof(win.WNDCLASSEX{})),
			LpfnWndProc:   syscall.NewCallback(gpuViewProc),
			HInstance:     win.GetModuleHandle(nil),
			HCursor:       0,
			LpszClassName: name,
		}
		if win.RegisterClassEx(&wc) == 0 {
			gpuClassErr = errors.New("注册显卡绘制窗口类失败")
		}
	})
	return gpuClassErr
}

// NewGPUPresenter creates the child window on parent (UI thread) and the
// D3D11 renderer for it. It fails without FFmpeg, D3D11 or a video
// processor; the caller then keeps drawing with GDI.
func NewGPUPresenter(parent win.HWND) (*GPUPresenter, error) {
	if !ffcodec.Built {
		return nil, errors.New("未编译 FFmpeg")
	}
	if err := registerGPUViewClass(); err != nil {
		return nil, err
	}
	// The parent must not paint over the child (DXGI content is lost then).
	style := win.GetWindowLong(parent, win.GWL_STYLE)
	win.SetWindowLong(parent, win.GWL_STYLE, style|int32(win.WS_CLIPCHILDREN))
	name, _ := syscall.UTF16PtrFromString(gpuViewClass)
	hwnd := win.CreateWindowEx(0, name, nil, win.WS_CHILD|win.WS_CLIPSIBLINGS,
		0, 0, 1, 1, parent, 0, win.GetModuleHandle(nil), nil)
	if hwnd == 0 {
		return nil, errors.New("创建显卡绘制窗口失败")
	}
	r, err := ffcodec.NewRender(uintptr(hwnd), 1, 1)
	if err != nil {
		win.DestroyWindow(hwnd)
		return nil, err
	}
	p := &GPUPresenter{parent: parent, hwnd: hwnd, render: r, w: 1, h: 1}
	gpuViews.Store(hwnd, p)
	return p, nil
}

// Active reports whether the newest picture was drawn through the card.
func (p *GPUPresenter) Active() bool { return p != nil && p.active.Load() }

// Failed reports whether drawing on the card failed for good, and why.
func (p *GPUPresenter) Failed() (bool, string) {
	if p == nil {
		return true, ""
	}
	return p.render.Failed()
}

// Show places the picture at x, y, w x h in the parent (UI thread).
func (p *GPUPresenter) Show(x, y, w, h int) {
	if p == nil || w <= 0 || h <= 0 {
		return
	}
	p.mu.Lock()
	moved := p.x != x || p.y != y || p.w != w || p.h != h || !p.shown
	resized := p.w != w || p.h != h
	p.x, p.y, p.w, p.h, p.shown = x, y, w, h, true
	p.mu.Unlock()
	if !moved {
		return
	}
	win.SetWindowPos(p.hwnd, 0, int32(x), int32(y), int32(w), int32(h),
		win.SWP_NOZORDER|win.SWP_NOACTIVATE|win.SWP_SHOWWINDOW)
	if resized {
		p.render.Resize(w, h)
	} else {
		p.render.Redraw()
	}
}

// Hide hides the picture window (UI thread); the parent paints instead.
func (p *GPUPresenter) Hide() {
	if p == nil {
		return
	}
	p.mu.Lock()
	was := p.shown
	p.shown = false
	p.mu.Unlock()
	if was {
		win.ShowWindow(p.hwnd, win.SW_HIDE)
	}
}

// Close destroys the window (UI thread). Decoders still open on the
// renderer keep it until they close; their drawing then fails harmlessly
// and they copy pictures back instead.
func (p *GPUPresenter) Close() {
	if p == nil {
		return
	}
	p.active.Store(false)
	gpuViews.Delete(p.hwnd)
	win.DestroyWindow(p.hwnd)
	p.render.Close()
}
