//go:build windows && cgo

package wasapi

import (
	"errors"
	"testing"

	"mxpyrd/internal/audio"
)

// TestDevices opens the real devices. Without a sound card (wine, Server
// 2012 R2 with Windows Audio stopped) every call must fail cleanly with an
// error, never crash; on a real machine it prints the mix formats.
func TestDevices(t *testing.T) {
	LockThread()
	id, err := DefaultID()
	t.Logf("默认播放设备 ID：%q，err=%v，无设备=%v", id, err, errors.Is(err, audio.ErrNoDevice))
	c, err := OpenCapture()
	if err != nil {
		t.Logf("回环采集打开失败（无声卡时正常）：%v，无设备=%v", err, errors.Is(err, audio.ErrNoDevice))
	} else {
		t.Logf("回环采集：%+v，设备 %q", c.Format(), c.DeviceID())
		_, n, _, err := c.Read()
		t.Logf("读取：%d 帧，err=%v", n, err)
		c.Close()
	}
	r, err := OpenRender()
	if err != nil {
		t.Logf("播放打开失败（无声卡时正常）：%v", err)
	} else {
		pad, err := r.Padding()
		t.Logf("播放：%+v，缓冲 %d 帧，已排队 %d，err=%v", r.Format(), r.BufferFrames(), pad, err)
		r.Close()
	}
	if prev, err := SetMute(false); err != nil {
		t.Logf("静音接口：%v", err)
	} else {
		t.Logf("静音接口可用，原状态 %v", prev)
	}
}
