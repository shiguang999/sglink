//go:build !(windows && cgo && ffmpeg)

package sound

import "mxpyrd/internal/audio"

// Backend returns nil: this build has no sound support.
func Backend() *audio.Backend { return nil }

func Version() string { return "" }
