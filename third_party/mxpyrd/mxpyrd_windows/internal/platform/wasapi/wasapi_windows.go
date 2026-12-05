//go:build windows && cgo

// Package wasapi provides the Windows devices of the remote sound pipeline:
// loopback capture of the default playback device (what the host hears),
// shared-mode render on the viewer, and muting the host's speakers.
package wasapi

/*
#cgo LDFLAGS: -lole32 -luuid
#include <stdlib.h>
#include "wasapi.h"
*/
import "C"

import (
	"fmt"
	"runtime"
	"unsafe"

	"golang.org/x/sys/windows"

	"mxpyrd/internal/audio"
)

// HRESULTs that mean "there is no sound device to use".
const (
	eNotFound          = 0x80070490
	errNotFound        = 0x80070002
	audNotRunning      = 0x88890010 // AUDCLNT_E_SERVICE_NOT_RUNNING
	audInvalidated     = 0x88890004 // AUDCLNT_E_DEVICE_INVALIDATED
	audDeviceInUse     = 0x8889000A
	classNotRegistered = 0x80040154
)

// HRError is a failed WASAPI call.
type HRError struct {
	Op string
	HR uint32
}

func (e *HRError) Error() string { return fmt.Sprintf("%s: HRESULT 0x%08X", e.Op, e.HR) }

func (e *HRError) Unwrap() error {
	switch e.HR {
	case eNotFound, errNotFound, audNotRunning, audInvalidated, classNotRegistered:
		return audio.ErrNoDevice
	}
	return nil
}

func check(op string, hr C.int) error {
	if int32(hr) < 0 {
		return &HRError{op, uint32(hr)}
	}
	return nil
}

// LockThread pins the goroutine to its thread and joins the MTA.
func LockThread() {
	runtime.LockOSThread()
	C.lr_com_init()
}

func kindOf(k C.int) audio.SampleKind {
	switch k {
	case 1:
		return audio.Int16
	case 2:
		return audio.Int24
	case 3:
		return audio.Int32
	}
	return audio.Float32
}

const idLen = 512

// DefaultID returns the default playback device's ID.
func DefaultID() (string, error) {
	var buf [idLen]uint16
	if err := check("GetDefaultAudioEndpoint", C.lr_default_id((*C.uint16_t)(unsafe.Pointer(&buf[0])), idLen)); err != nil {
		return "", err
	}
	return windows.UTF16ToString(buf[:]), nil
}

type capture struct {
	c    *C.lr_cap
	f    audio.Format
	id   string
	buf  unsafe.Pointer
	capF int
}

// OpenCapture opens a loopback capture of the default playback device.
func OpenCapture() (audio.Capture, error) {
	var c *C.lr_cap
	var rate, ch, kind C.int
	var id [idLen]uint16
	if err := check("loopback", C.lr_cap_open(&c, &rate, &ch, &kind, (*C.uint16_t)(unsafe.Pointer(&id[0])), idLen)); err != nil {
		return nil, err
	}
	f := audio.Format{Rate: int(rate), Channels: int(ch), Kind: kindOf(kind)}
	capF := f.Rate // one second
	return &capture{c: c, f: f, id: windows.UTF16ToString(id[:]), capF: capF,
		buf: C.malloc(C.size_t(capF * f.BytesPerFrame()))}, nil
}

func (c *capture) Format() audio.Format { return c.f }
func (c *capture) DeviceID() string     { return c.id }

func (c *capture) Read() ([]byte, int, bool, error) {
	var n C.int
	if err := check("capture", C.lr_cap_read(c.c, (*C.uint8_t)(c.buf), C.int(c.capF), &n)); err != nil {
		return nil, 0, false, err
	}
	if n == 0 {
		return nil, 0, false, nil
	}
	return C.GoBytes(c.buf, n*C.int(c.f.BytesPerFrame())), int(n), false, nil
}

func (c *capture) Close() {
	if c.c != nil {
		C.lr_cap_close(c.c)
		c.c = nil
	}
	if c.buf != nil {
		C.free(c.buf)
		c.buf = nil
	}
}

type render struct {
	r      *C.lr_ren
	f      audio.Format
	frames int
}

// OpenRender opens the default playback device for output.
func OpenRender() (audio.Render, error) {
	var r *C.lr_ren
	var rate, ch, kind, frames C.int
	if err := check("render", C.lr_ren_open(&r, &rate, &ch, &kind, &frames)); err != nil {
		return nil, err
	}
	return &render{r: r, f: audio.Format{Rate: int(rate), Channels: int(ch), Kind: kindOf(kind)}, frames: int(frames)}, nil
}

func (r *render) Format() audio.Format { return r.f }
func (r *render) BufferFrames() int    { return r.frames }

func (r *render) Padding() (int, error) {
	var p C.int
	if err := check("padding", C.lr_ren_padding(r.r, &p)); err != nil {
		return 0, err
	}
	return int(p), nil
}

func (r *render) Write(data []byte, frames int) error {
	if frames <= 0 || len(data) < frames*r.f.BytesPerFrame() {
		return nil
	}
	return check("write", C.lr_ren_write(r.r, (*C.uint8_t)(unsafe.Pointer(&data[0])), C.int(frames), C.int(r.f.BytesPerFrame())))
}

func (r *render) Close() {
	if r.r != nil {
		C.lr_ren_close(r.r)
		r.r = nil
	}
}

// SetMute mutes or unmutes the default playback device.
func SetMute(on bool) (bool, error) {
	var prev C.int
	v := C.int(0)
	if on {
		v = 1
	}
	err := check("mute", C.lr_set_mute(v, &prev))
	return prev != 0, err
}
