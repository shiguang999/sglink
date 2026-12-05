//go:build windows && cgo && ffmpeg

package ffcodec

/*
#include <stdlib.h>
#include "ff_rec.h"
*/
import "C"

import (
	"errors"
	"sync"
	"syscall"
	"unsafe"
)

// Recorder writes one MP4 segment (see ff_rec.h).
type Recorder struct {
	mu sync.Mutex
	r  *C.FFRec
}

// Extradata returns the codec configuration a keyframe carries (nil when
// none), used to start a new file when it changes.
func Extradata(codec int, key []byte) []byte {
	if len(key) == 0 {
		return nil
	}
	out := make([]byte, 4096)
	n := C.ff_extradata(C.int(codec), (*C.uchar)(unsafe.Pointer(&key[0])), C.int(len(key)),
		(*C.uchar)(unsafe.Pointer(&out[0])), C.int(len(out)))
	if n <= 0 {
		return nil
	}
	return out[:n]
}

// NewRecorder opens path with key as the first keyframe.
func NewRecorder(path string, codec, width, height int, key []byte, audio bool) (*Recorder, error) {
	if len(key) == 0 {
		return nil, errors.New("没有关键帧")
	}
	wp, err := syscall.UTF16FromString(path)
	if err != nil {
		return nil, err
	}
	errBuf := make([]byte, errCap)
	a := C.int(0)
	if audio {
		a = 1
	}
	r := C.ff_rec_open((*C.wchar_t)(unsafe.Pointer(&wp[0])), C.int(codec), C.int(width), C.int(height),
		(*C.uchar)(unsafe.Pointer(&key[0])), C.int(len(key)), a,
		(*C.char)(unsafe.Pointer(&errBuf[0])), C.int(len(errBuf)))
	if r == nil {
		return nil, cErr(errBuf)
	}
	return &Recorder{r: r}, nil
}

// Video appends one packet; ms counts from the start of the recording.
func (r *Recorder) Video(data []byte, ms int64, key bool) error {
	if len(data) == 0 {
		return nil
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.r == nil {
		return errors.New("录屏已结束")
	}
	k := C.int(0)
	if key {
		k = 1
	}
	if C.ff_rec_video(r.r, (*C.uchar)(unsafe.Pointer(&data[0])), C.int(len(data)), C.int64_t(ms), k) < 0 {
		return errors.New("写入画面失败")
	}
	return nil
}

// Audio appends interleaved stereo float samples (48 kHz).
func (r *Recorder) Audio(pcm []float32, frames int, ms int64) {
	if frames <= 0 || len(pcm) < frames*2 {
		return
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.r == nil {
		return
	}
	C.ff_rec_audio(r.r, (*C.float)(unsafe.Pointer(&pcm[0])), C.int(frames), C.int64_t(ms))
}

// Close finishes the file.
func (r *Recorder) Close() error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.r == nil {
		return nil
	}
	ret := C.ff_rec_close(r.r)
	r.r = nil
	if ret < 0 {
		return errors.New("录屏文件收尾失败")
	}
	return nil
}
