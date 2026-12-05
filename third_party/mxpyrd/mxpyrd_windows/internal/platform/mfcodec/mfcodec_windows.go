//go:build windows && cgo

// Package mfcodec wraps Windows Media Foundation H.264 / H.265 encoders and
// decoders (mf_codec.c). Media Foundation is loaded at run time, so the
// executable starts on systems without it and Available reports why video
// streaming is off there.
//
// Every encoder and decoder owns one goroutine locked to an OS thread with
// COM initialised as MTA; all Media Foundation calls of that instance run on
// it.
package mfcodec

/*
#cgo CFLAGS: -D_WIN32_WINNT=0x0601 -DWINVER=0x0601 -O2
#cgo LDFLAGS: -lole32
#include <stdlib.h>
#include "mf_codec.h"
*/
import "C"

import (
	"errors"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"
	"unsafe"
)

// Built reports whether this build contains the Media Foundation shim.
const Built = true

// worker runs functions on one locked OS thread with COM initialised.
type worker struct {
	calls chan func()
	done  chan struct{}
}

var startupMu sync.Mutex

func newWorker() (*worker, error) {
	w := &worker{calls: make(chan func()), done: make(chan struct{})}
	ready := make(chan error, 1)
	go func() {
		// The thread stays locked until the goroutine exits, so Go retires
		// it instead of reusing a thread with COM state.
		runtime.LockOSThread()
		defer close(w.done)
		if C.mxpyrd_mf_thread_init() == 0 {
			ready <- errors.New("COM 初始化失败")
			return
		}
		defer C.mxpyrd_mf_thread_uninit()
		if err := startup(); err != nil {
			ready <- err
			return
		}
		ready <- nil
		for f := range w.calls {
			f()
		}
	}()
	if err := <-ready; err != nil {
		<-w.done
		return nil, err
	}
	return w, nil
}

func (w *worker) run(f func()) {
	done := make(chan struct{})
	w.calls <- func() {
		defer close(done)
		f()
	}
	<-done
}

func (w *worker) stop() {
	close(w.calls)
	<-w.done
}

func startup() error {
	startupMu.Lock()
	defer startupMu.Unlock()
	var buf [256]C.char
	if C.mxpyrd_mf_startup(&buf[0], C.int(len(buf))) == 0 {
		return errors.New(C.GoString(&buf[0]))
	}
	return nil
}

var (
	availOnce sync.Once
	availErr  error
)

// Available reports whether Media Foundation can be used on this system.
func Available() error {
	availOnce.Do(func() {
		w, err := newWorker()
		if err != nil {
			availErr = err
			return
		}
		w.stop()
	})
	return availErr
}

// Info describes one codec transform found on the system.
type Info struct {
	Encoder bool
	Codec   int // 1 H.264, 2 H.265
	HW      bool
	Name    string
}

// Probe lists the H.264 / H.265 encoder and decoder transforms.
func Probe() ([]Info, error) {
	if err := Available(); err != nil {
		return nil, err
	}
	w, err := newWorker()
	if err != nil {
		return nil, err
	}
	defer w.stop()
	buf := make([]byte, 16384)
	w.run(func() {
		C.mxpyrd_mf_list((*C.char)(unsafe.Pointer(&buf[0])), C.int(len(buf)))
	})
	text := string(buf)
	if i := strings.IndexByte(text, 0); i >= 0 {
		text = text[:i]
	}
	var out []Info
	for _, line := range strings.Split(text, "\n") {
		f := strings.SplitN(line, "\t", 4)
		if len(f) != 4 {
			continue
		}
		codec, _ := strconv.Atoi(f[1])
		out = append(out, Info{Encoder: f[0] == "enc", Codec: codec, HW: f[2] == "1", Name: f[3]})
	}
	return out, nil
}

func cErr(buf []C.char) error {
	msg := C.GoString(&buf[0])
	if msg == "" {
		msg = "未知错误"
	}
	return errors.New(msg)
}

// Encoder is one Media Foundation video encoder.
type Encoder struct {
	w             *worker
	p             *C.MxpyrdEnc
	name          string
	hw            bool
	Width, Height int
	start         time.Time
	lastTS        int64
}

// NewEncoder creates an encoder for width x height (both even) NV12
// pictures. allowHW=false skips hardware encoders.
func NewEncoder(codec, width, height, fps, kbps int, allowHW bool) (*Encoder, error) {
	w, err := newWorker()
	if err != nil {
		return nil, err
	}
	e := &Encoder{w: w, Width: width, Height: height, start: time.Now()}
	var cerr [256]C.char
	hw := 0
	if allowHW {
		hw = 1
	}
	w.run(func() {
		e.p = C.mxpyrd_enc_create(C.int(codec), C.int(width), C.int(height), C.int(fps), C.int(kbps), C.int(hw),
			&cerr[0], C.int(len(cerr)))
		if e.p != nil {
			var name [160]C.char
			var isHW C.int
			C.mxpyrd_enc_info(e.p, &name[0], C.int(len(name)), &isHW)
			e.name = C.GoString(&name[0])
			e.hw = isHW != 0
		}
	})
	if e.p == nil {
		w.stop()
		return nil, cErr(cerr[:])
	}
	return e, nil
}

// Name is the transform's friendly name.
func (e *Encoder) Name() string { return e.name }

// Hardware reports whether a hardware MFT is in use.
func (e *Encoder) Hardware() bool { return e.hw }

// Encode compresses one BGRA picture (srcW x srcH, at most the encoder size;
// the rest is padded). A nil bgra re-encodes the previous picture. It
// returns an Annex-B access unit, or nil when the encoder buffered the input.
func (e *Encoder) Encode(bgra []byte, stride, srcW, srcH int, forceKey bool) ([]byte, bool, error) {
	if e.p == nil {
		return nil, false, errors.New("编码器已关闭")
	}
	if bgra != nil && (srcH <= 0 || stride <= 0 || len(bgra) < (srcH-1)*stride+srcW*4) {
		return nil, false, errors.New("输入缓冲区太小")
	}
	ts := int64(time.Since(e.start) / 100)
	if ts <= e.lastTS {
		ts = e.lastTS + 1
	}
	e.lastTS = ts
	fk := 0
	if forceKey {
		fk = 1
	}
	var out []byte
	var key bool
	var err error
	e.w.run(func() {
		var src *C.uchar
		if bgra != nil {
			src = (*C.uchar)(unsafe.Pointer(&bgra[0]))
		}
		var data *C.uchar
		var n, k C.int
		var cerr [256]C.char
		r := C.mxpyrd_enc_encode(e.p, src, C.int(stride), C.int(srcW), C.int(srcH), C.int(fk), C.longlong(ts),
			&data, &n, &k, &cerr[0], C.int(len(cerr)))
		switch {
		case r < 0:
			err = cErr(cerr[:])
		case r > 0 && n > 0:
			out = C.GoBytes(unsafe.Pointer(data), n)
			key = k != 0
		}
	})
	return out, key, err
}

// Describe reports the negotiated encoder state (for the self-test).
func (e *Encoder) Describe() string {
	if e.p == nil {
		return ""
	}
	var buf [256]C.char
	e.w.run(func() { C.mxpyrd_enc_describe(e.p, &buf[0], C.int(len(buf))) })
	return C.GoString(&buf[0])
}

// SetBitrate changes the target bitrate at run time.
func (e *Encoder) SetBitrate(kbps int) error {
	if e.p == nil {
		return errors.New("编码器已关闭")
	}
	ok := false
	e.w.run(func() { ok = C.mxpyrd_enc_set_bitrate(e.p, C.int(kbps)) != 0 })
	if !ok {
		return errors.New("编码器不支持动态码率")
	}
	return nil
}

// Close releases the encoder and its thread.
func (e *Encoder) Close() {
	if e.p == nil {
		return
	}
	e.w.run(func() { C.mxpyrd_enc_destroy(e.p) })
	e.p = nil
	e.w.stop()
}

// Decoder is one Media Foundation video decoder.
type Decoder struct {
	w    *worker
	p    *C.MxpyrdDec
	name string
	hw   bool
}

// NewDecoder creates a decoder; width/height are a hint.
func NewDecoder(codec, width, height int) (*Decoder, error) {
	w, err := newWorker()
	if err != nil {
		return nil, err
	}
	d := &Decoder{w: w}
	var cerr [256]C.char
	w.run(func() {
		d.p = C.mxpyrd_dec_create(C.int(codec), C.int(width), C.int(height), &cerr[0], C.int(len(cerr)))
		if d.p != nil {
			var name [160]C.char
			var isHW C.int
			C.mxpyrd_dec_info(d.p, &name[0], C.int(len(name)), &isHW)
			d.name = C.GoString(&name[0])
			d.hw = isHW != 0
		}
	})
	if d.p == nil {
		w.stop()
		return nil, cErr(cerr[:])
	}
	return d, nil
}

// Name is the transform's friendly name.
func (d *Decoder) Name() string { return d.name }

// Hardware reports whether the decoder runs on the GPU (always false: the
// decoders are used without a D3D device manager).
func (d *Decoder) Hardware() bool { return d.hw }

// Describe reports the negotiated output format (for the self-test).
func (d *Decoder) Describe() string {
	if d.p == nil {
		return ""
	}
	var buf [256]C.char
	d.w.run(func() { C.mxpyrd_dec_describe(d.p, &buf[0], C.int(len(buf))) })
	return C.GoString(&buf[0])
}

// DrainMode reports whether the decoder had to be drained after every frame
// to emit pictures without delay.
func (d *Decoder) DrainMode() bool {
	if d.p == nil {
		return false
	}
	on := false
	d.w.run(func() { on = C.mxpyrd_dec_drain_mode(d.p) != 0 })
	return on
}

// Decode feeds one access unit; when a picture comes out it is written as
// BGRA (cropped to w x h) into dst and true is returned.
func (d *Decoder) Decode(data, dst []byte, stride, w, h int) (bool, error) {
	if d.p == nil {
		return false, errors.New("解码器已关闭")
	}
	if len(data) == 0 {
		return false, nil
	}
	if w <= 0 || h <= 0 || stride < w*4 || len(dst) < (h-1)*stride+w*4 {
		return false, errors.New("输出缓冲区太小")
	}
	var got bool
	var err error
	d.w.run(func() {
		var cerr [256]C.char
		r := C.mxpyrd_dec_decode(d.p, (*C.uchar)(unsafe.Pointer(&data[0])), C.int(len(data)),
			(*C.uchar)(unsafe.Pointer(&dst[0])), C.int(stride), C.int(w), C.int(h), &cerr[0], C.int(len(cerr)))
		switch {
		case r < 0:
			err = cErr(cerr[:])
		case r > 0:
			got = true
		}
	})
	return got, err
}

// Close releases the decoder and its thread.
func (d *Decoder) Close() {
	if d.p == nil {
		return
	}
	d.w.run(func() { C.mxpyrd_dec_destroy(d.p) })
	d.p = nil
	d.w.stop()
}
