//go:build windows

package mfcodec

import (
	"fmt"
	"image"
	"image/png"
	"math"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

// Self-test parameters: 120 synthetic 1080p frames at 30 fps and 2 Mbps,
// a forced keyframe at frame 60 and a bitrate cut to 1 Mbps at frame 80.
const (
	stW          = 1920
	stH          = 1080
	stFrames     = 120
	stFPS        = 30
	stKbps       = 2000
	stKbpsLow    = 1000
	stForceKeyAt = 60
	stBitrateAt  = 80
)

// SelfTest checks Media Foundation, lists the codec transforms and runs an
// encode/decode loop for every codec that has an encoder. It returns a
// human readable report (Chinese, like the rest of the user-facing text).
func SelfTest() string {
	var b strings.Builder
	fmt.Fprintf(&b, "墨雪飘影远程 —— H.264/H.265 视频编解码自检\n")
	fmt.Fprintf(&b, "时间：%s，程序架构：%s\n\n", time.Now().Format("2006-01-02 15:04:05"), runtime.GOARCH)
	if !Built {
		fmt.Fprintf(&b, "结果：本程序编译时未启用 cgo，不包含 Media Foundation 编解码，只能使用 JPEG。\n")
		return b.String()
	}
	if err := Available(); err != nil {
		fmt.Fprintf(&b, "Media Foundation：不可用（%v）\n结果：只能使用 JPEG。\n", err)
		return b.String()
	}
	fmt.Fprintf(&b, "Media Foundation：可用\n\n")

	infos, err := Probe()
	if err != nil {
		fmt.Fprintf(&b, "枚举编解码器失败：%v\n", err)
	}
	has := map[string]bool{}
	fmt.Fprintf(&b, "系统中的编解码器（MFT）：\n")
	if len(infos) == 0 {
		fmt.Fprintf(&b, "  （没有找到任何 H.264/H.265 编解码器）\n")
	}
	for _, in := range infos {
		kind := "解码器"
		if in.Encoder {
			kind = "编码器"
		}
		hw := "软件"
		if in.HW {
			hw = "硬件"
		}
		fmt.Fprintf(&b, "  %s %s %s：%s\n", codecLabel(in.Codec), kind, hw, in.Name)
		has[fmt.Sprintf("%v-%d", in.Encoder, in.Codec)] = true
	}
	fmt.Fprintf(&b, "\n")

	for _, codec := range []int{1, 2} {
		if !has[fmt.Sprintf("true-%d", codec)] {
			fmt.Fprintf(&b, "== %s：没有编码器，跳过\n\n", codecLabel(codec))
			continue
		}
		hw := runCodecTest(&b, codec, true)
		if hw {
			// Also exercise the software fallback path.
			runCodecTest(&b, codec, false)
		}
	}
	fmt.Fprintf(&b, "说明：PSNR 越高画质越好（文字画面 >35 dB 为清晰）；编码/解码延迟 0 帧表示每输入一帧立即输出。\n")
	return b.String()
}

func codecLabel(codec int) string {
	if codec == 2 {
		return "H.265"
	}
	return "H.264"
}

// synth renders frames of a scrolling "document" with text-like glyphs and
// a moving coloured box.
type synth struct {
	doc  []byte // stW x docH BGRA
	docH int
}

func newSynth() *synth {
	s := &synth{docH: stH + 240}
	s.doc = make([]byte, stW*s.docH*4)
	for y := 0; y < s.docH; y++ {
		for x := 0; x < stW; x++ {
			p := s.doc[(y*stW+x)*4:]
			v := byte(235 - (x*20)/stW)
			p[0], p[1], p[2], p[3] = v, v, v-5, 255
		}
	}
	// Text lines every 24 px, glyph cells 12 x 16 with pseudo random dots.
	seed := uint32(12345)
	for line := 0; line*24+20 < s.docH; line++ {
		for col := 0; col*12+12 < stW-40; col++ {
			seed = seed*1664525 + 1013904223
			if seed>>28 < 3 {
				continue // a space
			}
			bits := seed
			for gy := 0; gy < 14; gy++ {
				for gx := 0; gx < 8; gx++ {
					if (bits>>uint((gy*8+gx)%32))&1 == 0 {
						continue
					}
					x := 40 + col*12 + gx
					y := line*24 + 4 + gy
					p := s.doc[(y*stW+x)*4:]
					p[0], p[1], p[2] = 30, 30, 30
				}
				bits = bits*69069 + 1
			}
		}
	}
	return s
}

func (s *synth) frame(i int, dst []byte) {
	off := (i * 2) % (s.docH - stH)
	copy(dst, s.doc[off*stW*4:(off+stH)*stW*4])
	bx := (i * 16) % (stW - 200)
	by := 300 + (i*4)%300
	for y := by; y < by+150; y++ {
		for x := bx; x < bx+200; x++ {
			p := dst[(y*stW+x)*4:]
			p[0], p[1], p[2] = byte(40+i), 120, byte(200-i)
		}
	}
}

func psnr(a, b []byte) float64 { return psnrStep(a, b, 2) }

func psnrStep(a, b []byte, step int) float64 {
	var sum float64
	n := 0
	for y := 0; y < stH; y += step {
		row := y * stW * 4
		for x := 0; x < stW; x += step {
			i := row + x*4
			for c := 0; c < 3; c++ {
				d := float64(a[i+c]) - float64(b[i+c])
				sum += d * d
			}
			n += 3
		}
	}
	if sum == 0 {
		return 99
	}
	mse := sum / float64(n)
	return 10 * math.Log10(255*255/mse)
}

// runCodecTest encodes and decodes the synthetic clip and reports the
// numbers. It returns whether a hardware encoder was used.
func runCodecTest(b *strings.Builder, codec int, allowHW bool) bool {
	mode := "优先硬件"
	if !allowHW {
		mode = "仅软件"
	}
	fmt.Fprintf(b, "== %s（%s），%dx%d，%d 帧，%d fps，%d kbps\n", codecLabel(codec), mode, stW, stH, stFrames, stFPS, stKbps)
	enc, err := NewEncoder(codec, stW, stH, stFPS, stKbps, allowHW)
	if err != nil {
		fmt.Fprintf(b, "  创建编码器失败：%v\n\n", err)
		return false
	}
	defer enc.Close()
	hwLabel := "软件"
	if enc.Hardware() {
		hwLabel = "硬件"
	}
	fmt.Fprintf(b, "  编码器：%s（%s），%s\n", enc.Name(), hwLabel, enc.Describe())

	dec, derr := NewDecoder(codec, stW, stH)
	if derr != nil {
		fmt.Fprintf(b, "  创建解码器失败：%v（只测试编码）\n", derr)
	} else {
		defer dec.Close()
		fmt.Fprintf(b, "  解码器：%s\n", dec.Name())
	}

	syn := newSynth()
	cur := make([]byte, stW*stH*4)
	out := make([]byte, stW*stH*4)
	ref := make([]byte, stW*stH*4)
	lastInput := 0
	var encQueue, decQueue []int
	var encTotal, decTotal time.Duration
	var encCalls, decCalls, outputs, pictures int
	maxEncLag, maxDecLag := 0, 0
	keyAt := map[int]bool{}
	bytesAt := map[int]int{}
	var psnrSum, psnrMin float64 = 0, 1000
	psnrN := 0
	decErrs := 0
	mismatched := 0
	var firstDecErr error
	bitrateOK := true
	var bitrateErr error

	feed := func(src []byte, idx int, force bool) error {
		t0 := time.Now()
		data, key, err := enc.Encode(src, stW*4, stW, stH, force)
		encTotal += time.Since(t0)
		encCalls++
		if err != nil {
			return err
		}
		if idx >= 0 {
			encQueue = append(encQueue, idx)
		}
		if len(encQueue) > maxEncLag {
			maxEncLag = len(encQueue)
		}
		if len(data) == 0 || len(encQueue) == 0 {
			return nil
		}
		fi := encQueue[0]
		encQueue = encQueue[1:]
		outputs++
		keyAt[fi] = key
		bytesAt[fi] = len(data)
		if dec == nil {
			return nil
		}
		decQueue = append(decQueue, fi)
		t1 := time.Now()
		got, err := dec.Decode(data, out, stW*4, stW, stH)
		decTotal += time.Since(t1)
		decCalls++
		if err != nil {
			decErrs++
			if firstDecErr == nil {
				firstDecErr = err
			}
			return nil
		}
		if len(decQueue) > maxDecLag {
			maxDecLag = len(decQueue)
		}
		if got {
			pictures++
			var di int
			if dec.DrainMode() {
				// Draining writes the newest picture last.
				di = decQueue[len(decQueue)-1]
				decQueue = decQueue[:0]
			} else {
				di = decQueue[0]
				decQueue = decQueue[1:]
			}
			// Compare with the best matching source frame (frames are
			// regenerated on demand), so encoder or decoder delays do not
			// distort the quality figure.
			best, bestIdx := -1.0, -1
			for k := 0; k <= lastInput; k++ {
				syn.frame(k, ref)
				if p := psnrStep(ref, out, 8); p > best {
					best, bestIdx = p, k
				}
			}
			if bestIdx >= 0 {
				syn.frame(bestIdx, ref)
				best = psnr(ref, out)
			}
			if pictures == 1 {
				fmt.Fprintf(b, "  解码输出：%s\n", dec.Describe())
				dumpPNG(fmt.Sprintf("%s_%v_dec.png", codecLabel(codec), allowHW), out)
				if bestIdx >= 0 {
					dumpPNG(fmt.Sprintf("%s_%v_src.png", codecLabel(codec), allowHW), ref)
				}
			}
			if bestIdx >= 0 {
				psnrSum += best
				psnrN++
				if best < psnrMin {
					psnrMin = best
				}
				if d := di - bestIdx; d != 0 {
					mismatched++
				}
			}
		}
		return nil
	}

	for i := 0; i < stFrames; i++ {
		syn.frame(i, cur)
		lastInput = i
		if i == stBitrateAt {
			if err := enc.SetBitrate(stKbpsLow); err != nil {
				bitrateOK = false
				bitrateErr = err
			}
		}
		if err := feed(cur, i, i == stForceKeyAt); err != nil {
			fmt.Fprintf(b, "  第 %d 帧编码失败：%v\n\n", i, err)
			return enc.Hardware()
		}
	}
	// Re-encoding the last picture (nil input) flushes a buffering encoder
	// and is what the host does to refine a static screen.
	repeatErr := error(nil)
	for k := 0; k < 4 && len(encQueue) > 0; k++ {
		if err := feed(nil, -1, false); err != nil {
			repeatErr = err
			break
		}
	}
	if repeatErr == nil {
		if err := feed(nil, -1, false); err != nil {
			repeatErr = err
		}
	}

	segment := func(from, to int) (avg float64) {
		sum, n := 0, 0
		for i := from; i < to; i++ {
			if v, ok := bytesAt[i]; ok {
				sum += v
				n++
			}
		}
		if n == 0 {
			return 0
		}
		return float64(sum) / float64(n)
	}
	total := 0
	for _, v := range bytesAt {
		total += v
	}
	fmt.Fprintf(b, "  编码：输入 %d 帧，输出 %d 帧，平均 %.1f ms/帧，最大延迟 %d 帧\n",
		stFrames, outputs, ms(encTotal, encCalls), maxEncLag-1)
	if outputs > 0 {
		fmt.Fprintf(b, "  码流：平均 %.1f KB/帧（%.0f kbps）\n", float64(total)/float64(outputs)/1024,
			float64(total)*8*stFPS/float64(outputs)/1000)
	}
	hi, lo := segment(30, stForceKeyAt), segment(stBitrateAt+10, stFrames)
	fmt.Fprintf(b, "  码率调整：2 Mbps 段 %.1f KB/帧，1 Mbps 段 %.1f KB/帧", hi/1024, lo/1024)
	switch {
	case !bitrateOK:
		fmt.Fprintf(b, " —— SetBitrate 失败（%v），运行时将改为重建编码器\n", bitrateErr)
	case hi > 0 && lo < hi*0.8:
		fmt.Fprintf(b, " —— 生效\n")
	default:
		fmt.Fprintf(b, " —— 未见明显变化\n")
	}
	otherKeys := 0
	for i, k := range keyAt {
		if k && i != 0 && i != stForceKeyAt {
			otherKeys++
		}
	}
	fmt.Fprintf(b, "  关键帧：第 0 帧 %s，强制第 %d 帧 %s，其他关键帧 %d 个\n",
		yesNo(keyAt[0]), stForceKeyAt, yesNo(keyAt[stForceKeyAt]), otherKeys)
	if repeatErr != nil {
		fmt.Fprintf(b, "  重复编码上一帧：失败（%v）\n", repeatErr)
	} else {
		fmt.Fprintf(b, "  重复编码上一帧：正常\n")
	}
	if dec != nil {
		fmt.Fprintf(b, "  解码：输入 %d 帧，输出 %d 帧，平均 %.1f ms/帧，最大延迟 %d 帧，错误 %d 次",
			decCalls, pictures, ms(decTotal, decCalls), maxDecLag-1, decErrs)
		if dec.DrainMode() {
			fmt.Fprintf(b, "（解码器不支持低延迟，已改为逐帧排空）")
		}
		fmt.Fprintf(b, "\n")
		if firstDecErr != nil {
			fmt.Fprintf(b, "  首个解码错误：%v\n", firstDecErr)
		}
		if psnrN > 0 {
			fmt.Fprintf(b, "  画质：平均 PSNR %.1f dB，最低 %.1f dB（%d 帧对比，%d 帧与预期序号不一致）\n",
				psnrSum/float64(psnrN), psnrMin, psnrN, mismatched)
		}
	}
	verdict := "通过"
	if outputs < stFrames*9/10 || !keyAt[0] || (dec != nil && (pictures < outputs*9/10 || decErrs > 0)) {
		verdict = "有问题，请把本报告发给开发者"
	}
	fmt.Fprintf(b, "  结论：%s\n\n", verdict)
	return enc.Hardware()
}

// dumpPNG saves a BGRA frame when MXPYRD_SELFTEST_DUMP names a directory,
// so a broken decode can be inspected.
func dumpPNG(name string, bgra []byte) {
	dir := os.Getenv("MXPYRD_SELFTEST_DUMP")
	if dir == "" {
		return
	}
	img := image.NewNRGBA(image.Rect(0, 0, stW, stH))
	for i := 0; i < stW*stH; i++ {
		img.Pix[i*4+0] = bgra[i*4+2]
		img.Pix[i*4+1] = bgra[i*4+1]
		img.Pix[i*4+2] = bgra[i*4+0]
		img.Pix[i*4+3] = 255
	}
	f, err := os.Create(filepath.Join(dir, name))
	if err != nil {
		return
	}
	defer f.Close()
	_ = png.Encode(f, img)
}

func ms(d time.Duration, n int) float64 {
	if n == 0 {
		return 0
	}
	return float64(d.Microseconds()) / 1000 / float64(n)
}

func yesNo(v bool) string {
	if v {
		return "是"
	}
	return "否"
}
