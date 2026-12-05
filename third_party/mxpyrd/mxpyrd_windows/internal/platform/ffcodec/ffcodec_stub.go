//go:build !(windows && cgo && ffmpeg)

package ffcodec

import "errors"

// Built reports whether this binary carries FFmpeg.
const Built = false

var errNotBuilt = errors.New("未编译 FFmpeg")

func Version() string                     { return "" }
func HardwareEncoders(codec int) []string { return nil }

type Encoder struct{}

const (
	SoftwareOnly         = 0
	HardwareThenSoftware = 1
	HardwareOnly         = 2
)

func NewEncoder(codec, width, height, fps, kbps, mode int) (*Encoder, error) {
	return nil, errNotBuilt
}
func NewEncoderFull(codec, width, height, fps, kbps, mode int, full bool) (*Encoder, error) {
	return nil, errNotBuilt
}
func (e *Encoder) FullChroma() bool { return false }
func (e *Encoder) Encode(bgra []byte, stride, w, h int, forceKey bool) ([]byte, bool, error) {
	return nil, false, errNotBuilt
}
func (e *Encoder) SetBitrate(kbps int) error { return errNotBuilt }
func (e *Encoder) CanInvalidate() bool       { return false }
func (e *Encoder) LastSeq() int64            { return -1 }
func (e *Encoder) InvalidateFrom(int64) bool { return false }
func (e *Encoder) Name() string              { return "" }
func (e *Encoder) Hardware() bool            { return false }
func (e *Encoder) Close()                    {}

type Decoder struct{}

func NewDecoder(codec int) (*Decoder, error)   { return nil, errNotBuilt }
func NewHWDecoder(codec int) (*Decoder, error) { return nil, errNotBuilt }
func (d *Decoder) Hardware() bool              { return false }
func TakeLog() string                          { return "" }

// Render is the v1.28 graphics-card renderer (FFmpeg builds only).
type Render struct{}

func NewRender(hwnd uintptr, w, h int) (*Render, error)     { return nil, errNotBuilt }
func NewHWDecoderOn(codec int, r *Render) (*Decoder, error) { return nil, errNotBuilt }
func (r *Render) Resize(w, h int)                           {}
func (r *Render) Redraw()                                   {}
func (r *Render) Failed() (bool, string)                    { return true, "未编译 FFmpeg" }
func (r *Render) Close()                                    {}
func (d *Decoder) Presented() bool                          { return false }
func (d *Decoder) Decode(data, dst []byte, stride, w, h int) (bool, error) {
	return false, errNotBuilt
}
func (d *Decoder) Name() string { return "" }
func (d *Decoder) Close()       {}

// SelfTest is empty without FFmpeg.
func SelfTest() string { return "FFmpeg：本程序未内置\n\n" }

// HasAV1Decoder reports whether the build has the dav1d AV1 decoder.
func HasAV1Decoder() bool { return false }

// Recorder is unavailable without FFmpeg.
type Recorder struct{}

func Extradata(codec int, key []byte) []byte { return nil }
func NewRecorder(path string, codec, width, height int, key []byte, audio bool) (*Recorder, error) {
	return nil, errNotBuilt
}
func (r *Recorder) Video(data []byte, ms int64, key bool) error { return errNotBuilt }
func (r *Recorder) Audio(pcm []float32, frames int, ms int64)   {}
func (r *Recorder) Close() error                                { return nil }

func NewEncoderGPU(codec, width, height, fps, kbps int, dev uintptr) (*Encoder, error) {
	return nil, errNotBuilt
}
func (e *Encoder) GPU() bool { return false }
func (e *Encoder) EncodeGPU(tex uintptr, forceKey bool) ([]byte, bool, error) {
	return nil, false, errNotBuilt
}
