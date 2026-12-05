//go:build windows && cgo && ffmpeg

// Package ffcodec wraps a statically linked FFmpeg: NVENC / AMF / Quick Sync
// hardware encoders, libx264 as the software encoder and FFmpeg's native
// H.264 / H.265 decoders. Built only with the "ffmpeg" tag (see build.sh).
package ffcodec

/*
#cgo CFLAGS: -O2
#include <stdlib.h>
#include "ff_codec.h"
*/
import "C"

import (
	"errors"
	"fmt"
	"runtime"
	"strings"
	"sync"
	"unsafe"
)

// workers is how many cores colour conversion may use: half the logical
// processors (the rest stay free for capture, the encoder's own threads and
// the network), at least 1 and at most 8.
var workers = func() int {
	n := runtime.NumCPU() / 2
	if n < 1 {
		n = 1
	}
	if n > 8 {
		n = 8
	}
	return n
}()

// parallel runs fn(0..n-1), on separate goroutines when n > 1.
func parallel(n int, fn func(i int)) {
	if n <= 1 {
		fn(0)
		return
	}
	var wg sync.WaitGroup
	wg.Add(n - 1)
	for i := 1; i < n; i++ {
		go func(i int) {
			defer wg.Done()
			fn(i)
		}(i)
	}
	fn(0)
	wg.Wait()
}

// Built reports whether this binary carries FFmpeg.
const Built = true

const errCap = 512

func cErr(buf []byte) error {
	n := 0
	for n < len(buf) && buf[n] != 0 {
		n++
	}
	if n == 0 {
		return errors.New("未知错误")
	}
	return errors.New(string(buf[:n]))
}

// SetLogLevel turns FFmpeg's own log (stderr) on, for tests: 48 = debug.
func SetLogLevel(level int) { C.ff_log_level(C.int(level)) }

// Version is the FFmpeg version string.
func Version() string { return C.GoString(C.ff_version()) }

var (
	hwOnce sync.Once
	hwMask [4]int
)

// HardwareEncoders returns the hardware encoders that open on this machine
// for codec (1 H.264, 2 H.265, 3 AV1): nvenc, amf, qsv.
func HardwareEncoders(codec int) []string {
	hwOnce.Do(func() {
		hwMask[1] = int(C.ff_probe_hw(1))
		hwMask[2] = int(C.ff_probe_hw(2))
		hwMask[3] = int(C.ff_probe_hw(3))
	})
	if codec < 1 || codec > 3 {
		return nil
	}
	var out []string
	for i, n := range []string{"NVENC", "AMF", "QSV"} {
		if hwMask[codec]&(1<<i) != 0 {
			out = append(out, n)
		}
	}
	return out
}

// Encoder is one FFmpeg encoder instance; not safe for concurrent use.
type Encoder struct {
	e    *C.FFEnc
	name string
	hw   bool
	full bool // 4:4:4
}

// Encoder selection modes for NewEncoder.
const (
	SoftwareOnly         = 0 // libx264
	HardwareThenSoftware = 1
	HardwareOnly         = 2 // NVENC / AMF / Quick Sync
)

// NewEncoder opens the first working encoder for mode.
func NewEncoder(codec, width, height, fps, kbps, mode int) (*Encoder, error) {
	return NewEncoderFull(codec, width, height, fps, kbps, mode, false)
}

// NewEncoderFull is NewEncoder that, with full set, prefers 4:4:4 chroma
// (NVENC, libx264); FullChroma reports whether it got it.
func NewEncoderFull(codec, width, height, fps, kbps, mode int, full bool) (*Encoder, error) {
	name := make([]byte, 128)
	errBuf := make([]byte, errCap)
	var hw, is444 C.int
	ah := C.int(mode)
	fc := C.int(0)
	if full {
		fc = 1
	}
	e := C.ff_enc_open(C.int(codec), C.int(width), C.int(height), C.int(fps), C.int(kbps), ah, fc,
		(*C.char)(unsafe.Pointer(&name[0])), C.int(len(name)), &hw, &is444,
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if e == nil {
		return nil, cErr(errBuf)
	}
	return &Encoder{e: e, name: C.GoString((*C.char)(unsafe.Pointer(&name[0]))), hw: hw != 0, full: is444 != 0}, nil
}

// FullChroma reports a 4:4:4 encoder.
func (e *Encoder) FullChroma() bool { return e.full }

// NewEncoderGPU opens a hardware encoder fed from BGRA textures on the D3D11
// device dev (the DXGI duplicator's), v1.28.
func NewEncoderGPU(codec, width, height, fps, kbps int, dev uintptr) (*Encoder, error) {
	name := make([]byte, 128)
	errBuf := make([]byte, errCap)
	_ = TakeLog()
	e := C.ff_enc_open_gpu(C.int(codec), C.int(width), C.int(height), C.int(fps), C.int(kbps), unsafe.Pointer(dev),
		(*C.char)(unsafe.Pointer(&name[0])), C.int(len(name)), (*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if e == nil {
		err := cErr(errBuf)
		if l := strings.TrimSpace(TakeLog()); l != "" {
			err = fmt.Errorf("%v。FFmpeg：%s", err, strings.ReplaceAll(l, "\n", " | "))
		}
		return nil, err
	}
	return &Encoder{e: e, name: C.GoString((*C.char)(unsafe.Pointer(&name[0]))), hw: true}, nil
}

// GPU reports an encoder opened by NewEncoderGPU.
func (e *Encoder) GPU() bool { return e.e != nil && C.ff_enc_is_gpu(e.e) != 0 }

// EncodeGPU encodes the BGRA texture tex (0 re-encodes the previous one).
func (e *Encoder) EncodeGPU(tex uintptr, forceKey bool) ([]byte, bool, error) {
	if e.e == nil {
		return nil, false, errors.New("编码器已关闭")
	}
	fk := C.int(0)
	if forceKey {
		fk = 1
	}
	var out *C.uchar
	var outLen, key C.int
	errBuf := make([]byte, errCap)
	r := C.ff_enc_encode_gpu(e.e, unsafe.Pointer(tex), fk, &out, &outLen, &key,
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if r < 0 {
		return nil, false, cErr(errBuf)
	}
	if r == 0 || outLen == 0 {
		return nil, false, nil
	}
	return C.GoBytes(unsafe.Pointer(out), outLen), key != 0, nil
}

// Encode compresses a BGRA picture (nil re-encodes the previous one).
func (e *Encoder) Encode(bgra []byte, stride, w, h int, forceKey bool) ([]byte, bool, error) {
	if e.e == nil {
		return nil, false, errors.New("编码器已关闭")
	}
	if bgra != nil {
		if len(bgra) < stride*h {
			return nil, false, errors.New("输入缓冲区太小")
		}
		// Convert (or, for encoders that take BGRA, copy) in stripes on
		// several cores, then encode the prepared picture.
		n := int(C.ff_enc_begin(e.e, C.int(w), C.int(h), C.int(workers)))
		if n < 1 {
			return nil, false, errors.New("颜色转换失败")
		}
		src := (*C.uchar)(unsafe.Pointer(&bgra[0]))
		parallel(n, func(i int) {
			C.ff_enc_stripe(e.e, C.int(i), src, C.int(stride))
		})
		runtime.KeepAlive(bgra)
	}
	var src *C.uchar
	fk := C.int(0)
	if forceKey {
		fk = 1
	}
	var out *C.uchar
	var outLen, key C.int
	errBuf := make([]byte, errCap)
	r := C.ff_enc_encode(e.e, src, C.int(stride), C.int(w), C.int(h), fk, &out, &outLen, &key,
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if r < 0 {
		return nil, false, cErr(errBuf)
	}
	if r == 0 || outLen == 0 {
		return nil, false, nil
	}
	return C.GoBytes(unsafe.Pointer(out), outLen), key != 0, nil
}

// CanInvalidate reports whether the encoder supports reference frame
// invalidation (libx264).
func (e *Encoder) CanInvalidate() bool { return e.e != nil && C.ff_enc_can_invalidate(e.e) != 0 }

// LastSeq is the sequence number (pts) of the newest frame Encode returned,
// -1 before the first.
func (e *Encoder) LastSeq() int64 {
	if e.e == nil {
		return -1
	}
	return int64(C.ff_enc_last_pts(e.e))
}

// InvalidateFrom makes the encoder stop referencing the frame with sequence
// number seq and every later one.
func (e *Encoder) InvalidateFrom(seq int64) bool {
	return e.e != nil && C.ff_enc_invalidate(e.e, C.longlong(seq)) == 0
}

// SetBitrate changes the target bitrate when the encoder supports it.
func (e *Encoder) SetBitrate(kbps int) error {
	if e.e == nil || C.ff_enc_set_bitrate(e.e, C.int(kbps)) == 0 {
		return errors.New("编码器不支持运行时调整码率")
	}
	return nil
}

func (e *Encoder) Name() string   { return e.name }
func (e *Encoder) Hardware() bool { return e.hw }

func (e *Encoder) Close() {
	if e.e != nil {
		C.ff_enc_close(e.e)
		e.e = nil
	}
}

// Decoder is one FFmpeg decoder instance.
type Decoder struct {
	d    *C.FFDec
	name string
}

// NewDecoder opens a software decoder.
func NewDecoder(codec int) (*Decoder, error) { return newDecoder(codec, false, nil) }

// NewHWDecoder opens a D3D11VA (graphics card) decoder (v1.27).
func NewHWDecoder(codec int) (*Decoder, error) { return newDecoder(codec, true, nil) }

// NewHWDecoderOn opens a D3D11VA decoder that draws its pictures through r
// (v1.28); pictures r cannot draw are copied back as with NewHWDecoder.
func NewHWDecoderOn(codec int, r *Render) (*Decoder, error) { return newDecoder(codec, true, r) }

// Render draws decoded pictures on a window with the graphics card (v1.28).
type Render struct {
	r *C.FFRender
}

// NewRender opens a D3D11 device and a swap chain on hwnd (w x h pixels).
func NewRender(hwnd uintptr, w, h int) (*Render, error) {
	errBuf := make([]byte, errCap)
	r := C.ff_render_open(unsafe.Pointer(hwnd), C.int(w), C.int(h), (*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if r == nil {
		return nil, cErr(errBuf)
	}
	return &Render{r: r}, nil
}

// Resize sets the picture size and draws the newest picture again.
func (r *Render) Resize(w, h int) {
	if r != nil && r.r != nil {
		C.ff_render_resize(r.r, C.int(w), C.int(h))
	}
}

// Redraw shows the newest picture again (the window was uncovered).
func (r *Render) Redraw() {
	if r != nil && r.r != nil {
		C.ff_render_redraw(r.r)
	}
}

// Failed reports whether drawing failed, and why.
func (r *Render) Failed() (bool, string) {
	if r == nil || r.r == nil {
		return true, "未打开"
	}
	buf := make([]byte, 200)
	f := C.ff_render_failed(r.r, (*C.char)(unsafe.Pointer(&buf[0])), C.int(len(buf)))
	return f != 0, C.GoString((*C.char)(unsafe.Pointer(&buf[0])))
}

// Close drops this reference; decoders on r keep it alive until they close.
func (r *Render) Close() {
	if r != nil && r.r != nil {
		C.ff_render_close(r.r)
		r.r = nil
	}
}

func newDecoder(codec int, hw bool, rend *Render) (*Decoder, error) {
	name := make([]byte, 128)
	errBuf := make([]byte, errCap)
	h := 0
	if hw {
		h = 1
	}
	var cr *C.FFRender
	if rend != nil {
		cr = rend.r
	}
	d := C.ff_dec_open(C.int(codec), C.int(h), cr, (*C.char)(unsafe.Pointer(&name[0])), C.int(len(name)),
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if d == nil {
		return nil, cErr(errBuf)
	}
	return &Decoder{d: d, name: C.GoString((*C.char)(unsafe.Pointer(&name[0])))}, nil
}

// Decode feeds one access unit and writes a picture into dst (BGRA).
func (d *Decoder) Decode(data, dst []byte, stride, w, h int) (bool, error) {
	if d.d == nil {
		return false, errors.New("解码器已关闭")
	}
	if len(data) == 0 || len(dst) < stride*h {
		return false, nil
	}
	errBuf := make([]byte, errCap)
	r := C.ff_dec_send(d.d, (*C.uchar)(unsafe.Pointer(&data[0])), C.int(len(data)),
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if r < 0 {
		return false, cErr(errBuf)
	}
	if r == 0 {
		return false, nil
	}
	if C.ff_dec_presented(d.d) != 0 {
		return true, nil // already on the window; dst is left as it was
	}
	defer C.ff_dec_end(d.d)
	n := int(C.ff_dec_begin(d.d, C.int(w), C.int(h), C.int(workers)))
	if n < 1 {
		return false, errors.New("颜色转换失败")
	}
	out := (*C.uchar)(unsafe.Pointer(&dst[0]))
	parallel(n, func(i int) {
		C.ff_dec_stripe(d.d, C.int(i), out, C.int(stride))
	})
	runtime.KeepAlive(dst)
	return true, nil
}

func (d *Decoder) Name() string { return d.name }

// TakeLog returns FFmpeg's recent warnings and errors (empty unless a
// hardware decoder was opened) and clears them.
func TakeLog() string {
	buf := make([]byte, 1400)
	n := C.ff_take_log((*C.char)(unsafe.Pointer(&buf[0])), C.int(len(buf)))
	return string(buf[:int(n)])
}

// Presented reports whether the newest picture was drawn on the window by
// the renderer instead of being written into dst (v1.28).
func (d *Decoder) Presented() bool { return d.d != nil && C.ff_dec_presented(d.d) != 0 }

// Hardware reports whether the newest picture was decoded on the card.
func (d *Decoder) Hardware() bool { return d.d != nil && C.ff_dec_is_hw(d.d) != 0 }

func (d *Decoder) Close() {
	if d.d != nil {
		C.ff_dec_close(d.d)
		d.d = nil
	}
}

// HasAV1Decoder reports whether the build has the dav1d AV1 decoder.
func HasAV1Decoder() bool { return C.ff_has_dav1d() != 0 }
