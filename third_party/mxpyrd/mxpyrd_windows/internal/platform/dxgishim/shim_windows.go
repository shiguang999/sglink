//go:build windows && cgo

// Package dxgishim exposes the Windows Desktop Duplication API (DXGI 1.2) to
// the capture layer. The heavy COM work lives in dxgi_dup.c, which is compiled
// by the C toolchain so every D3D11 / DXGI call is type checked instead of
// being hand declared in Go.
//
// Desktop Duplication only exists on Windows 8 / Server 2012 and later; the
// capture layer probes Supported() and keeps using GDI when it is false.
package dxgishim

/*
#cgo CFLAGS: -D_WIN32_WINNT=0x0602 -DWINVER=0x0602 -DWIN32_LEAN_AND_MEAN -O2
#cgo LDFLAGS: -ldxgi -ld3d11 -ldxguid
#include <stdlib.h>
#include "dxgi_dup.h"
*/
import "C"

import (
	"errors"
	"unsafe"
)

// Capture result codes returned by Dup.Capture.
const (
	Frame = 1
	Idle  = 0
	Error = -1
	Lost  = -2
)

// Rect is a rectangle in output pixel coordinates.
type Rect struct {
	Left   int32
	Top    int32
	Right  int32
	Bottom int32
}

// Width reports the rectangle width.
func (r Rect) Width() int { return int(r.Right - r.Left) }

// Height reports the rectangle height.
func (r Rect) Height() int { return int(r.Bottom - r.Top) }

// Supported reports whether Desktop Duplication can be used on this system.
func Supported() bool { return C.mxpyrd_dup_supported() != 0 }

// OutputCount returns the number of display outputs across all adapters.
func OutputCount() int { return int(C.mxpyrd_dup_output_count()) }

// OutputRect returns the desktop rectangle of one output.
func OutputRect(index int) (Rect, bool) {
	var l, t, r, b C.int
	if C.mxpyrd_dup_output_rect(C.int(index), &l, &t, &r, &b) == 0 {
		return Rect{}, false
	}
	return Rect{Left: int32(l), Top: int32(t), Right: int32(r), Bottom: int32(b)}, true
}

// Dup owns one IDXGIOutputDuplication and its staging texture.
type Dup struct {
	p *C.MxpyrdDup
}

// Create starts duplicating one output.
func Create(index int) (*Dup, error) {
	buf := make([]C.char, 256)
	p := C.mxpyrd_dup_create(C.int(index), &buf[0], C.int(len(buf)))
	if p == nil {
		msg := C.GoString(&buf[0])
		if msg == "" {
			msg = "未知的 DXGI 错误"
		}
		return nil, errors.New(msg)
	}
	return &Dup{p: p}, nil
}

// Size returns the duplicated output size in pixels.
func (d *Dup) Size() (int, int) {
	if d == nil || d.p == nil {
		return 0, 0
	}
	var w, h C.int
	if C.mxpyrd_dup_size(d.p, &w, &h) == 0 {
		return 0, 0
	}
	return int(w), int(h)
}

// SetGPU (v1.28) makes Capture copy frames into a texture on the
// duplicator's device instead of reading them back into dst.
func (d *Dup) SetGPU(on bool) {
	if d != nil && d.p != nil {
		v := C.int(0)
		if on {
			v = 1
		}
		C.mxpyrd_dup_set_gpu(d.p, v)
	}
}

// GPUTexture returns the newest texture frame and its D3D11 device (0 when
// the last capture was not a texture frame). Valid until the next Capture.
func (d *Dup) GPUTexture() (tex, dev uintptr) {
	if d == nil || d.p == nil {
		return 0, 0
	}
	var dv unsafe.Pointer
	t := C.mxpyrd_dup_gpu_texture(d.p, &dv)
	return uintptr(t), uintptr(dv)
}

// Close releases every COM object.
func (d *Dup) Close() {
	if d == nil || d.p == nil {
		return
	}
	C.mxpyrd_dup_destroy(d.p)
	d.p = nil
}

// Capture acquires one frame into dst and fills dirty with the changed
// rectangles. It returns Frame, Idle, Error or Lost.
func (d *Dup) Capture(dst []byte, stride, timeoutMS int, dirty []Rect) (code, w, h, dirtyCount int) {
	if d == nil || d.p == nil || len(dst) == 0 || stride <= 0 {
		return Error, 0, 0, 0
	}

	var cw, ch, cn C.int
	var dirtyPtr *C.RECT
	if len(dirty) > 0 {
		// Rect is four int32 values, exactly the layout of a Win32 RECT, and it
		// contains no Go pointers, so the Go memory can be handed to C for the
		// duration of the call without copying or allocating.
		if unsafe.Sizeof(Rect{}) != unsafe.Sizeof(C.RECT{}) {
			return Error, 0, 0, 0
		}
		dirtyPtr = (*C.RECT)(unsafe.Pointer(&dirty[0]))
	}

	code = int(C.mxpyrd_dup_capture(d.p,
		(*C.uchar)(unsafe.Pointer(&dst[0])), C.int(len(dst)), C.int(stride),
		&cw, &ch, C.int(timeoutMS),
		dirtyPtr, C.int(len(dirty)), &cn))
	if code != Frame {
		return code, 0, 0, 0
	}

	w, h = int(cw), int(ch)
	if cn > 0 && dirtyPtr != nil {
		n := int(cn)
		if n > len(dirty) {
			n = len(dirty)
		}
		for i := 0; i < n; i++ {
			dirty[i] = Rect{
				Left:   int32(dirtyPtr.left),
				Top:    int32(dirtyPtr.top),
				Right:  int32(dirtyPtr.right),
				Bottom: int32(dirtyPtr.bottom),
			}
			dirtyPtr = (*C.RECT)(unsafe.Add(unsafe.Pointer(dirtyPtr), int(unsafe.Sizeof(C.RECT{}))))
		}
		dirtyCount = n
	} else if cn < 0 {
		// The driver could not provide dirty rectangles; the caller has to
		// fall back to diffing frames on the CPU.
		dirtyCount = -1
	}
	return code, w, h, dirtyCount
}
