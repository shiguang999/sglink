//go:build windows

package ui

import (
	"fmt"
	"strings"

	"mxpyrd/internal/session"
)

// displayScale is how much the window shrinks (or enlarges) the remote
// picture; 0 before the first frame.
func (v *screenView) displayScale() float64 {
	v.mu.Lock()
	defer v.mu.Unlock()
	if v.frame == nil || v.frame.Width <= 0 || v.dest.Width <= 0 {
		return 0
	}
	return float64(v.dest.Width) / float64(v.frame.Width)
}

func mbps(kbytesPerSec float64) string {
	m := kbytesPerSec * 8 * 1024 / 1e6
	if m < 1 {
		return fmt.Sprintf("%.0f kbps", m*1000)
	}
	return fmt.Sprintf("%.1f Mbps", m)
}

// statsText builds the session status line and its tooltip. The line ends
// with what currently limits the picture; the tooltip has the whole
// pipeline (capture, encode, network, decode, display) and a hint.
func statsText(st session.Stats, scale float64, monitor string) (line, tip string) {
	rtt := st.RTT.Milliseconds()
	if !st.HasHost {
		line = fmt.Sprintf("%s   %d×%d   %.1f FPS   %s   %d ms", monitor, st.Width, st.Height, st.FPS, mbps(st.KBps), rtt)
		return line, "对方版本较旧，没有画质诊断信息（被控端升级到 v1.12.1 后显示瓶颈）"
	}
	h := st.Host
	codec := h.Codec
	if codec != "JPEG" {
		if h.Hardware {
			codec += " 硬件"
		} else {
			codec += " 软件"
		}
	}
	if st.UDP {
		codec += " · UDP"
	}
	size := fmt.Sprintf("%d×%d", h.SentW, h.SentH)
	if h.NativeW > 0 && h.SentW > 0 && h.SentW < h.NativeW-8 {
		size = fmt.Sprintf("%d×%d→%d×%d", h.NativeW, h.NativeH, h.SentW, h.SentH)
	}
	bottleneck := h.Bottleneck(st.FPS, scale)
	if st.Decoder != "" && h.FPS > 0 && st.DecodeMs > 1000/float64(h.FPS)*0.8 {
		bottleneck = fmt.Sprintf("本机解码太慢（%.0f ms/帧）；", st.DecodeMs) + bottleneck
	}
	line = fmt.Sprintf("%s · %s · %.0f/%d FPS · %s · %d ms · 瓶颈：%s",
		codec, size, st.FPS, h.FPS, mbps(st.KBps), rtt, bottleneck)

	var b strings.Builder
	fmt.Fprintf(&b, "画面：远程 %d×%d，传输 %d×%d（%s）\n", h.NativeW, h.NativeH, h.SentW, h.SentH, monitor)
	fmt.Fprintf(&b, "采集：%s，%.1f ms/帧\n", h.Backend, h.CaptureMs)
	if h.Codec == "JPEG" {
		fmt.Fprintf(&b, "编码：JPEG 质量 %d（设定 %d，%s档），%.1f ms/帧\n", h.JPEGQ, h.UserQ, presetLabel(h.Level), h.EncodeMs)
	} else {
		fmt.Fprintf(&b, "编码：%s「%s」，目标码率 %d kbps（%s档），%.1f ms/帧，%.0f 帧/秒\n",
			codec, h.Encoder, h.Kbps, presetLabel(h.Level), h.EncodeMs, h.Encoded)
	}
	limit := "原生"
	if h.UserW > 0 {
		limit = fmt.Sprintf("宽 %d", h.UserW)
	}
	fmt.Fprintf(&b, "设定上限：分辨率 %s，帧率 %d；当前目标帧率 %d\n", limit, h.UserFPS, h.FPS)
	qos := "未启用（对方版本较旧）"
	if h.QoS {
		qos = fmt.Sprintf("比例 %.0f%%，排队 %d ms", h.Ratio*100, h.QueueMs)
	}
	fmt.Fprintf(&b, "网络：实际 %s，RTT %d ms，自适应 %s\n", mbps(st.KBps), rtt, qos)
	if st.UDP {
		fmt.Fprintf(&b, "传输：UDP + 纠错码，已修复 %d 帧，丢弃 %d 帧（丢弃后等下一个关键帧）\n", st.UDPRepaired, st.UDPLost)
	}
	if st.Decoder != "" {
		hw := "软件"
		if st.DecoderHW {
			hw = "硬件"
		}
		fmt.Fprintf(&b, "解码：%s「%s」，%.1f ms/帧\n", hw, st.Decoder, st.DecodeMs)
	}
	if scale > 0 {
		fmt.Fprintf(&b, "显示：缩放 %.0f%%\n", scale*100)
	}
	if adv := h.Advice(scale); adv != "" {
		b.WriteString("\n建议：\n" + adv)
	}
	return line, strings.TrimRight(b.String(), "\n")
}

func presetLabel(level int) string {
	switch level {
	case 0:
		return "流畅"
	case 2:
		return "清晰"
	}
	return "均衡"
}
