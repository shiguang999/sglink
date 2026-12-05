package session

import (
	"encoding/binary"
	"time"
)

// Viewer screen size (v1.24). The viewer tells the host its screen
// resolution right after connecting:
//
//	viewer -> host  MsgViewerScreen [ver=1][width u16][height u16]
//
// physical pixels of the viewer's primary screen. A host that has to plug
// in a virtual display (no monitor) sizes it to match, so the picture is
// not a 1080p desktop blown up on a 2K / 4K screen. Older hosts ignore the
// message; older viewers never send it and the host falls back.
const MsgViewerScreen byte = 0x34

func encodeViewerScreen(w, h int) []byte {
	b := make([]byte, 5)
	b[0] = 1
	binary.BigEndian.PutUint16(b[1:], uint16(w))
	binary.BigEndian.PutUint16(b[3:], uint16(h))
	return b
}

func decodeViewerScreen(p []byte) (int, int, bool) {
	if len(p) < 5 || p[0] < 1 {
		return 0, 0, false
	}
	w, h := int(binary.BigEndian.Uint16(p[1:])), int(binary.BigEndian.Uint16(p[3:]))
	if w <= 0 || h <= 0 {
		return 0, 0, false
	}
	return w, h, true
}

// announceScreen sends the viewer's screen size (viewer side).
func (c *Client) announceScreen() {
	if c.opts.ScreenSize == nil {
		return
	}
	w, h := c.opts.ScreenSize()
	if w <= 0 || h <= 0 || w > 0xFFFF || h > 0xFFFF {
		return
	}
	c.enqueueImportant(MsgViewerScreen, encodeViewerScreen(w, h))
}

func (hs *hostSession) onViewerScreen(payload []byte) {
	w, h, ok := decodeViewerScreen(payload)
	if !ok {
		return
	}
	hs.viewerScreen.Store(uint32(w)<<16 | uint32(h))
	select {
	case hs.viewerScreenCh <- struct{}{}:
	default:
	}
}

// waitViewerScreen returns the viewer's screen size, waiting up to max for
// it to arrive; 0, 0 when the viewer did not send it (older viewer).
func (hs *hostSession) waitViewerScreen(max time.Duration) (int, int) {
	if v := hs.viewerScreen.Load(); v != 0 {
		return int(v >> 16), int(v & 0xFFFF)
	}
	t := time.NewTimer(max)
	defer t.Stop()
	select {
	case <-hs.viewerScreenCh:
	case <-hs.stop:
	case <-t.C:
	}
	v := hs.viewerScreen.Load()
	return int(v >> 16), int(v & 0xFFFF)
}
