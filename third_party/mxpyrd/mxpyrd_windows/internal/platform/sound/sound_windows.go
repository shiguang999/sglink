//go:build windows && cgo && ffmpeg

// Package sound wires the Windows sound devices and libopus into the
// remote sound pipeline. Builds without FFmpeg have no libopus and no sound.
package sound

import (
	"mxpyrd/internal/audio"
	"mxpyrd/internal/audio/opus"
	"mxpyrd/internal/platform/wasapi"
)

// Backend returns the system's sound backend, or nil when this build has
// no sound support.
func Backend() *audio.Backend {
	return &audio.Backend{
		OpenCapture: wasapi.OpenCapture,
		DefaultID:   wasapi.DefaultID,
		OpenRender:  wasapi.OpenRender,
		SetMute:     wasapi.SetMute,
		Codec:       opus.Codec{},
		LockThread:  wasapi.LockThread,
	}
}

// Version describes the codec for logs.
func Version() string { return opus.Version() }
