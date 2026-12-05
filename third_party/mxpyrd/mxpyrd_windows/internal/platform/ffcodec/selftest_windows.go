//go:build windows && cgo && ffmpeg

package ffcodec

import (
	"fmt"
	"math"
	"strings"
	"time"
)

const (
	ftW, ftH, ftFrames, ftFPS, ftKbps = 1920, 1080, 120, 30, 4000
)

// SelfTest encodes and decodes a synthetic 1080p clip with every FFmpeg
// encoder that opens here and reports speed, latency and quality.
func SelfTest() string {
	var b strings.Builder
	fmt.Fprintf(&b, "FFmpeg：%s（内置）\n", Version())
	av1Dec := "无"
	if HasAV1Decoder() {
		av1Dec = "dav1d"
	}
	fmt.Fprintf(&b, "  可用硬件编码器：H.264 %s；H.265 %s；AV1 %s\n  AV1 解码器：%s\n\n",
		list(HardwareEncoders(1)), list(HardwareEncoders(2)), list(HardwareEncoders(3)), av1Dec)
	for _, codec := range []int{1, 2, 3} {
		if len(HardwareEncoders(codec)) > 0 {
			runTest(&b, codec, HardwareOnly)
		}
		if codec == 1 {
			runTest(&b, codec, SoftwareOnly)
		}
	}
	return b.String()
}

func list(l []string) string {
	if len(l) == 0 {
		return "无"
	}
	return strings.Join(l, "、")
}

// synthFrame draws a scrolling page of text-like dots and a moving box.
func synthFrame(i int, dst []byte) {
	// Static page with a moving box, except frames 40-59 which scroll
	// (a typical desktop: mostly still, sometimes a page scroll).
	off := 0
	if i >= 40 && i < 60 {
		off = (i - 39) * 8
	} else if i >= 60 {
		off = 160
	}
	for y := 0; y < ftH; y++ {
		row := dst[y*ftW*4 : (y+1)*ftW*4]
		dy := y + off
		line := dy / 24
		gy := dy % 24
		for x := 0; x < ftW; x++ {
			v := byte(235 - (x*20)/ftW)
			if gy >= 4 && gy < 18 && x >= 40 && x < ftW-40 {
				col := (x - 40) / 12
				gx := (x - 40) % 12
				h := uint32(line*7919+col*104729) * 2654435761
				if gx < 8 && h>>29 > 1 && (h>>uint(((gy-4)/3)*4+gx/2))&1 == 1 {
					v = 30
				}
			}
			p := row[x*4:]
			p[0], p[1], p[2], p[3] = v, v, v, 255
		}
	}
	bx, by := (i*16)%(ftW-200), 300+(i*4)%300
	for y := by; y < by+150; y++ {
		for x := bx; x < bx+200; x++ {
			p := dst[(y*ftW+x)*4:]
			p[0], p[1], p[2] = 40, 120, 220
		}
	}
}

func psnr(a, b []byte) float64 {
	var sum float64
	n := 0
	for i := 0; i+3 < len(a) && i+3 < len(b); i += 16 {
		for c := 0; c < 3; c++ {
			d := float64(a[i+c]) - float64(b[i+c])
			sum += d * d
			n++
		}
	}
	if sum == 0 {
		return 99
	}
	return 10 * math.Log10(255*255/(sum/float64(n)))
}

func runTest(b *strings.Builder, codec, mode int) {
	label := map[int]string{1: "H.264", 2: "H.265", 3: "AV1"}[codec]
	kind := map[int]string{HardwareOnly: "硬件", SoftwareOnly: "软件"}[mode]
	fmt.Fprintf(b, "== FFmpeg %s %s编码，%dx%d，%d 帧，%d fps，%d kbps\n", label, kind, ftW, ftH, ftFrames, ftFPS, ftKbps)
	enc, err := NewEncoder(codec, ftW, ftH, ftFPS, ftKbps, mode)
	if err != nil {
		fmt.Fprintf(b, "  打开编码器失败：%v\n\n", err)
		return
	}
	defer enc.Close()
	dec, err := NewDecoder(codec)
	if err != nil {
		fmt.Fprintf(b, "  打开解码器失败：%v\n\n", err)
		return
	}
	defer dec.Close()
	fmt.Fprintf(b, "  编码器：%s；解码器：%s\n", enc.Name(), dec.Name())

	src := make([][]byte, ftFrames)
	out := make([]byte, ftW*ftH*4)
	var encDur, decDur time.Duration
	var bytes, outFrames, decoded, keys, encErr, decErr int
	var maxEnc time.Duration
	forcedKey := false
	bitrateOK := true
	var psnrSum, psnrMin, psnrLast float64 = 0, 99, 0
	pending := []int{} // frame indexes encoded but not yet decoded
	for i := 0; i < ftFrames; i++ {
		src[i] = make([]byte, ftW*ftH*4)
		synthFrame(i, src[i])
		if i == 80 && enc.SetBitrate(ftKbps/2) != nil {
			bitrateOK = false
		}
		t := time.Now()
		data, key, err := enc.Encode(src[i], ftW*4, ftW, ftH, i == 60)
		d := time.Since(t)
		encDur += d
		if d > maxEnc {
			maxEnc = d
		}
		if err != nil {
			encErr++
			continue
		}
		pending = append(pending, i)
		if len(data) == 0 {
			continue
		}
		outFrames++
		bytes += len(data)
		if key {
			keys++
			if i == 60 {
				forcedKey = true
			}
		}
		t = time.Now()
		got, err := dec.Decode(data, out, ftW*4, ftW, ftH)
		decDur += time.Since(t)
		if err != nil {
			decErr++
			continue
		}
		if got {
			decoded++
			// The decoded picture is the oldest frame still pending.
			idx := pending[0]
			pending = pending[1:]
			p := psnr(src[idx], out)
			psnrSum += p
			psnrLast = p
			if p < psnrMin {
				psnrMin = p
			}
		}
		if i > 2 {
			src[i-3] = nil
		}
	}
	fps := float64(ftFrames) / encDur.Seconds()
	fmt.Fprintf(b, "  编码：输入 %d 帧，输出 %d 帧，平均 %.1f ms/帧（约 %.0f fps），最慢 %.1f ms，错误 %d 次\n",
		ftFrames, outFrames, float64(encDur.Microseconds())/1000/ftFrames, fps, float64(maxEnc.Microseconds())/1000, encErr)
	if outFrames > 0 {
		fmt.Fprintf(b, "  码流：平均 %.1f KB/帧（%d kbps）；关键帧 %d 个，强制关键帧 %s；运行时调码率 %s\n",
			float64(bytes)/1024/float64(outFrames), bytes*8*ftFPS/1000/outFrames, keys,
			map[bool]string{true: "正常", false: "未生效"}[forcedKey], map[bool]string{true: "支持", false: "不支持（会重建编码器）"}[bitrateOK])
	}
	avg := 0.0
	if decoded > 0 {
		avg = psnrSum / float64(decoded)
		fmt.Fprintf(b, "  解码：输出 %d 帧，平均 %.1f ms/帧，错误 %d 次；画质 PSNR 平均 %.1f dB，最低 %.1f dB，画面静止后 %.1f dB\n",
			decoded, float64(decDur.Microseconds())/1000/float64(decoded), decErr, avg, psnrMin, psnrLast)
	} else {
		fmt.Fprintf(b, "  解码：没有输出画面，错误 %d 次\n", decErr)
	}
	ok := encErr == 0 && decErr == 0 && decoded >= ftFrames-5 && psnrLast > 30
	fmt.Fprintf(b, "  结论：%s\n\n", map[bool]string{true: "正常", false: "有问题，请把本报告发给开发者"}[ok])
}
