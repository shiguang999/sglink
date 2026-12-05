//go:build windows && !cgo

// Package mfcodec wraps Windows Media Foundation video codecs. This build
// was made without cgo, so every entry point reports that video streaming is
// unavailable and the session keeps using JPEG.
package mfcodec

import "errors"

// Built reports whether this build contains the Media Foundation shim.
const Built = false

var errNoCgo = errors.New("本次构建未启用 cgo，H.264/H.265 不可用")

// Available reports whether Media Foundation can be used.
func Available() error { return errNoCgo }

// Info describes one codec transform found on the system.
type Info struct {
	Encoder bool
	Codec   int
	HW      bool
	Name    string
}

// Probe lists the codec transforms.
func Probe() ([]Info, error) { return nil, errNoCgo }

// Encoder is unavailable without cgo.
type Encoder struct{ Width, Height int }

// NewEncoder always fails without cgo.
func NewEncoder(codec, width, height, fps, kbps int, allowHW bool) (*Encoder, error) {
	return nil, errNoCgo
}

func (e *Encoder) Name() string   { return "" }
func (e *Encoder) Hardware() bool { return false }
func (e *Encoder) Encode(bgra []byte, stride, srcW, srcH int, forceKey bool) ([]byte, bool, error) {
	return nil, false, errNoCgo
}
func (e *Encoder) Describe() string          { return "" }
func (e *Encoder) SetBitrate(kbps int) error { return errNoCgo }
func (e *Encoder) Close()                    {}

// Decoder is unavailable without cgo.
type Decoder struct{}

// NewDecoder always fails without cgo.
func NewDecoder(codec, width, height int) (*Decoder, error) { return nil, errNoCgo }

func (d *Decoder) Name() string     { return "" }
func (d *Decoder) Hardware() bool   { return false }
func (d *Decoder) DrainMode() bool  { return false }
func (d *Decoder) Describe() string { return "" }
func (d *Decoder) Decode(data, dst []byte, stride, w, h int) (bool, error) {
	return false, errNoCgo
}
func (d *Decoder) Close() {}
