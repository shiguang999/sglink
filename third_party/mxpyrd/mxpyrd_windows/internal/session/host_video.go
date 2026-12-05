package session

import (
	"time"
)

// Video streaming on the host side (H.264 / H.265 through a
// VideoEncoderFactory, Media Foundation on Windows).
//
// The viewer announces what it can decode with MsgCodecCaps; the read loop
// picks a codec (chooseCodec) and hands it to the capture loop through
// hostSession.codecWant. In video mode the capture loop encodes the whole
// captured frame whenever it changed and sends it as MsgVideo; MsgVideo is
// counted and acknowledged exactly like MsgFrame, so the in-flight window and
// the QoS controller keep working. QoS drives the bitrate instead of the JPEG
// quality. Any encoder failure falls back to software encoding and then to
// the JPEG path, which stays the default for older peers.

const (
	// videoRefineFrames re-encodes a picture that stopped changing a few
	// times, so a frame squeezed by the rate control sharpens up instead of
	// staying blurry. After that a static screen costs no bandwidth.
	videoRefineFrames = 3
	videoRefineDelay  = 150 * time.Millisecond
	// videoBitrateLogEvery rate-limits the bitrate log lines.
	videoBitrateLogEvery = 5 * time.Second
	// videoRetryWidth is the width tried once when no encoder accepts the
	// native size (Windows 7's software H.264 encoder stops at 1920x1088).
	videoRetryWidth = 1920
	// videoReinitEvery bounds how often an encoder without runtime bitrate
	// control is recreated for a new bitrate (each recreation costs an IDR).
	videoReinitEvery = 10 * time.Second
)

type hostVideo struct {
	h  *Host
	hs *hostSession

	codec      byte  // negotiated codec, CodecJPEG while video is off
	viewerCaps uint8 // what the viewer can decode, for the H.265 -> H.264 retry
	want444    bool  // the viewer asked for 4:4:4 (CodecCap444)
	// keyWait counts encoder outputs left for a requested keyframe;
	// keyByReopen: this session's encoder ignores requests, so reopen it.
	keyWait     int
	keyByReopen bool

	enc      VideoEncoder
	encCodec byte
	w, ht    int
	kbps     int
	hwFailed bool
	// v1.28: a hardware encoder that errors is first re-created once
	// (hwRetried, cleared after a minute without errors), then the next
	// codec is tried on hardware (AV1 -> H.265 -> H.264), and only after
	// H.264 fails on hardware too does hwFailed switch to software.
	hwRetried  bool
	hwErrAt    time.Time
	fixedNoted bool // the "no runtime bitrate" line was logged
	// v1.28 graphics-card encoding: encGPU / encDev describe the open
	// encoder, nextDev the device the next one should use (0: memory
	// frames); gpuFailed turns it off for the rest of the session.
	encGPU     bool
	encDev     uintptr
	nextDev    uintptr
	gpuFailed  bool
	gpuRetried bool
	gpuErrAt   time.Time
	widthCap   int // capture width limit after an encoder refused the size

	refine     int // refinement re-encodes left for the current picture
	pending    int // inputs the encoder holds without output yet
	flush      int // extra inputs allowed to flush a buffering encoder
	lastChange time.Time

	// Rate control: encoders budget bits per frame as bitrate / fps. When
	// capture cannot keep up with the target frame rate (GDI on a VM takes
	// ~50 ms a frame against a 60 fps target), each frame would get a
	// fraction of its share and the picture stays blurred. tickStart is set
	// by the capture loop; tickCost is the smoothed full cost (capture, diff,
	// encode) of a tick with a new picture.
	tickStart time.Time
	tickCost  float64 // ms, EMA
	// skipCost: ticks right after an encoder was (re)created are not
	// measured (v1.27). Opening Quick Sync takes hundreds of milliseconds;
	// counting it made the host think capture ran at 1-7 fps, boost the
	// bitrate up to 4x, re-create the encoder for the new bitrate (Quick
	// Sync cannot change it at runtime), measure that again, and so on:
	// a new encoder and keyframe every ~10 seconds on an idle desktop.
	skipCost  int
	rateBoost float64 // bitrate multiplier given to the encoder

	lastBoostLog time.Time

	// Reference frame invalidation, see the end of this file.
	rfiLog   [rfiHistory]rfiEntry
	rfiCarry bool // the next frame sent is a recovery frame
	rfiDone  int
	rfiKey   int
	rfiLogAt time.Time

	loggedKbps   int
	lastLog      time.Time
	lastReinit   time.Time
	bitrateFixed bool // the encoder rejected runtime bitrate changes
}

func (v *hostVideo) active() bool {
	return v.codec != CodecJPEG && v.h.opts.Video != nil
}

func (v *hostVideo) closeEncoder() {
	if v.enc != nil {
		v.enc.Close()
		v.enc = nil
	}
	v.resetRFI()
	v.pending = 0
	v.refine = 0
	v.flush = 0
}

func (v *hostVideo) close() {
	v.closeEncoder()
}

// switchTo applies a new negotiation result.
func (v *hostVideo) switchTo(codec byte, viewerCaps uint8) {
	v.viewerCaps = viewerCaps
	if want := viewerCaps&CodecCap444 != 0; want != v.want444 {
		// True colour switched on or off: the next frame opens a new
		// encoder (and so starts with a keyframe).
		v.want444 = want
		v.closeEncoder()
	}
	if codec == v.codec {
		return
	}
	wasVideo := v.codec != CodecJPEG
	v.closeEncoder()
	v.codec = codec
	if codec == CodecJPEG && wasVideo {
		v.h.logf("视频编码：已切回 JPEG")
		_ = v.hs.conn.WriteMsg(MsgCodecInfo, encodeCodecInfo(CodecInfo{Codec: CodecJPEG, Name: "JPEG"}))
	}
}

// fallback gives up on video for this session and tells the viewer.
func (v *hostVideo) fallback(reason string) {
	v.h.logf("视频编码不可用，回退 JPEG：%s", reason)
	v.closeEncoder()
	v.codec = CodecJPEG
	_ = v.hs.conn.WriteMsg(MsgCodecInfo, encodeCodecInfo(CodecInfo{Codec: CodecJPEG, Name: "JPEG"}))
}

// Results of ensureEncoder.
const (
	encReady = iota
	encAbandon
	encRetrySmaller
	encSkip // this frame cannot be encoded; the next one comes from memory
)

// gpuWanted reports whether frames should come as textures for a
// graphics-card encoder (v1.28): the setting is on, video runs on a
// hardware encoder and the viewer did not ask for 4:4:4.
func (v *hostVideo) gpuWanted() bool {
	if !v.active() || v.want444 || v.gpuFailed || v.hwFailed {
		return false
	}
	gf, ok := v.h.opts.Video.(GPUEncoderFactory)
	return ok && gf.GPUEncodeEnabled()
}

// ensureEncoder (re)creates the encoder for a w x h picture.
func (v *hostVideo) ensureEncoder(w, h, kbps int) int {
	if v.enc != nil && v.w == w && v.ht == h && v.encCodec == v.codec {
		return encReady
	}
	v.closeEncoder()
	fps := int(v.hs.fps.Load())
	if fps < 1 {
		fps = 15
	}
	for {
		var enc VideoEncoder
		var err error
		if v.nextDev != 0 {
			gf, _ := v.h.opts.Video.(GPUEncoderFactory)
			if gf != nil {
				enc, err = gf.NewEncoderGPU(v.codec, w, h, fps, kbps, v.nextDev)
			}
			if gf == nil || err != nil {
				v.gpuFailed = true
				v.h.logf("显存直编不可用（%v），改用普通编码", err)
				return encSkip
			}
			v.encGPU, v.encDev = true, v.nextDev
		} else if ff, ok := v.h.opts.Video.(FullChromaEncoderFactory); ok && v.want444 {
			enc, err = ff.NewEncoderFull(v.codec, w, h, fps, kbps, !v.hwFailed, true)
		} else {
			enc, err = v.h.opts.Video.NewEncoder(v.codec, w, h, fps, kbps, !v.hwFailed)
		}
		if v.nextDev == 0 {
			v.encGPU, v.encDev = false, 0
		}
		if err == nil {
			v.enc, v.encCodec, v.w, v.ht, v.kbps = enc, v.codec, w, h, kbps
			v.loggedKbps, v.lastLog, v.lastReinit = kbps, time.Now(), time.Now()
			v.skipCost = 3
			// v1.28: find out right away whether the bitrate can change at
			// runtime (same value, harmless); before, the first change
			// found out and Quick Sync was re-created twice at the start.
			if err := enc.SetBitrate(kbps); err != nil {
				v.bitrateFixed = true
				if !v.fixedNoted {
					v.fixedNoted = true
					v.h.logf("编码器「%s」不支持运行时调整码率，码率变化时重建编码器（不做帧率补偿）", enc.Name())
				}
			} else {
				v.bitrateFixed = false
			}
			chroma := ""
			if fc, ok := enc.(FullChromaEncoder); ok && fc.FullChroma() {
				chroma = "，真彩 4:4:4"
			} else if v.want444 {
				chroma = "，控制端要真彩但本机编码器不支持 4:4:4，用 4:2:0"
			}
			v.h.logf("视频编码：%s，%s编码器「%s」，%dx%d，%d kbps%s",
				CodecName(v.codec), hwLabel(enc.Hardware()), enc.Name(), w, h, kbps, chroma)
			_ = v.hs.conn.WriteMsg(MsgCodecInfo, encodeCodecInfo(CodecInfo{
				Codec: v.codec, Hardware: enc.Hardware(), Name: enc.Name(),
			}))
			return encReady
		}
		v.h.logf("创建 %s 编码器失败（%dx%d）：%v", CodecName(v.codec), w, h, err)
		if v.codec != CodecH264 && v.viewerCaps&CodecCapH264 != 0 &&
			v.h.opts.Video.EncoderCaps()&CodecCapH264 != 0 {
			v.codec = CodecH264
			continue
		}
		if w > videoRetryWidth && v.widthCap == 0 {
			v.widthCap = videoRetryWidth
			v.h.logf("视频编码：改为宽度 %d 重试", videoRetryWidth)
			return encRetrySmaller
		}
		v.fallback("无法创建编码器")
		return encAbandon
	}
}

// updateBitrate follows the QoS target, rate-limiting log lines and encoder
// re-creation.
func (v *hostVideo) updateBitrate(kbps int, ratio float64, fps int) {
	if v.enc == nil || kbps == v.kbps {
		return
	}
	diff := absInt(kbps - v.kbps)
	if diff*10 < v.kbps {
		return // below 10 %: not worth touching the encoder
	}
	if !v.bitrateFixed {
		if err := v.enc.SetBitrate(kbps); err != nil {
			v.bitrateFixed = true
			v.h.logf("编码器不支持运行时调整码率（%v），改为按需重建编码器", err)
		} else {
			v.kbps = kbps
		}
	}
	if v.bitrateFixed {
		if diff*10 < v.kbps*3 || time.Since(v.lastReinit) < videoReinitEvery {
			return
		}
		// Recreated on the next frame with the new bitrate (starts with an IDR).
		v.closeEncoder()
		v.kbps = kbps
		v.lastReinit = time.Now()
	}
	if time.Since(v.lastLog) >= videoBitrateLogEvery && absInt(kbps-v.loggedKbps)*10 >= v.loggedKbps {
		v.h.logf("网络自适应：视频码率 %d kbps，帧率 %d（比例 %.2f）", kbps, fps, ratio)
		v.loggedKbps, v.lastLog = kbps, time.Now()
	}
}

// encode compresses img (nil re-encodes the previous picture) and sends the
// result. ok=false means video was abandoned and the caller must continue
// with JPEG; err is a connection failure.
func (v *hostVideo) encode(img *Image, forceKey bool, level int, ratio float64, fps int) (ok bool, err error) {
	w, h := v.w, v.ht
	if img != nil {
		w, h = img.Width, img.Height
	}
	target := videoBitrateKbps(w, h, level, ratio)
	if m := int(v.hs.maxKbps.Load()); m > 0 {
		// The sound shares the cap (v1.19).
		if a := int(v.hs.audioKbps.Load()); a > 0 {
			m -= a
			if m < 100 {
				m = 100
			}
		}
		if target > m {
			target = m
		}
	}
	kbps := v.encoderKbps(target, fps)
	if img != nil {
		// v1.28: texture frames need the graphics-card encoder on their
		// device, memory frames the normal one.
		wantGPU := img.GPUTex != 0
		if v.enc != nil && (v.encGPU != wantGPU || (wantGPU && v.encDev != img.GPUDev)) {
			v.closeEncoder()
		}
		v.nextDev = 0
		if wantGPU {
			if v.gpuFailed {
				v.hs.needFull.Store(true)
				return true, nil
			}
			v.nextDev = img.GPUDev
		}
	}
	if img == nil {
		if v.enc == nil {
			return true, nil
		}
	} else if r := v.ensureEncoder(w, h, kbps); r != encReady {
		if r == encRetrySmaller || r == encSkip {
			v.hs.needFull.Store(true)
		}
		return r == encRetrySmaller || r == encSkip, nil
	}
	v.updateBitrate(kbps, ratio, fps)
	if v.enc == nil {
		// The bitrate change closed the encoder; recreate it right away.
		if img == nil {
			return true, nil
		}
		if v.ensureEncoder(w, h, kbps) == encAbandon {
			return false, nil
		}
		if v.enc == nil {
			return true, nil
		}
	}

	if first, ok := v.hs.takeRFI(); ok {
		if !forceKey && v.applyRFI(first) {
			v.rfiCarry = true
			v.noteRFI(true)
		} else {
			if !forceKey {
				v.noteRFI(false)
			}
			forceKey = true
		}
	}
	if forceKey && v.keyByReopen && img != nil {
		// This encoder ignores keyframe requests (seen with av1_qsv): a
		// fresh encoder always starts with one.
		v.closeEncoder()
		if v.ensureEncoder(w, h, kbps) != encReady || v.enc == nil {
			v.hs.needFull.Store(true)
			return true, nil
		}
	}
	if forceKey && v.keyWait == 0 {
		v.keyWait = keyWaitOutputs
	}
	encStart := time.Now()
	data, key, encErr := v.enc.Encode(img, forceKey)
	if img != nil {
		v.hs.encTimer.add(time.Since(encStart))
		v.noteTickCost()
	}
	if encErr != nil {
		if v.encGPU {
			// Same policy as other hardware errors: one rebuild (av1_qsv
			// fails now and then on the memory path too), then give up the
			// texture path for this session.
			if v.gpuRetried && time.Since(v.gpuErrAt) > time.Minute {
				v.gpuRetried = false
			}
			v.gpuErrAt = time.Now()
			if !v.gpuRetried {
				v.gpuRetried = true
				v.h.logf("显存直编出错（%v），重建编码器再试一次", encErr)
			} else {
				v.gpuFailed = true
				v.h.logf("显存直编再次出错（%v），改用普通编码", encErr)
			}
			v.closeEncoder()
			v.hs.needFull.Store(true)
			return true, nil
		}
		if v.enc.Hardware() && !v.hwFailed {
			name := v.enc.Name()
			if v.hwRetried && time.Since(v.hwErrAt) > time.Minute {
				v.hwRetried = false // the last error was long ago: retry again
			}
			v.hwErrAt = time.Now()
			v.bitrateFixed = false
			v.closeEncoder()
			v.hs.needFull.Store(true)
			switch next := v.nextHWCodec(); {
			case !v.hwRetried:
				v.hwRetried = true
				v.h.logf("硬件编码器「%s」出错（%v），重建编码器再试一次", name, encErr)
			case next != 0:
				v.hwRetried = false
				v.h.logf("硬件编码器「%s」再次出错（%v），改用 %s 硬件编码", name, encErr, CodecName(next))
				v.codec = next
			default:
				v.hwFailed = true
				v.h.logf("硬件编码器「%s」再次出错（%v），改用软件编码器", name, encErr)
			}
			return true, nil
		}
		v.fallback(encErr.Error())
		return false, nil
	}
	if len(data) == 0 {
		v.pending++
		return true, nil
	}
	v.pending = 0
	if key {
		v.keyWait = 0
	} else if v.keyWait > 0 {
		v.keyWait--
		if v.keyWait == 0 {
			// Asked for a keyframe and got none: the viewer would wait
			// for it forever (v1.25 test2, av1_qsv). Reopen the encoder
			// now and for every later request.
			if !v.keyByReopen {
				v.h.logf("编码器「%s」没有按要求出关键帧，改为重建编码器来出关键帧", v.enc.Name())
			}
			v.keyByReopen = true
			v.closeEncoder()
			v.hs.needFull.Store(true)
		}
	}
	if u := v.hs.udpState(); u != nil {
		u.kbps.Store(int32(v.kbps))
	}
	recovery := v.rfiCarry && !key
	v.rfiCarry = false
	id, err := v.hs.writeVideo(encodeVideo(VideoFrame{
		Codec: v.encCodec, Key: key, Width: v.w, Height: v.ht, Data: data, Recovery: recovery,
	}))
	v.rememberSent(id)
	return true, err
}

// noteTickCost records how long a tick with a new picture took from the
// start of its capture to the end of its encode.
func (v *hostVideo) noteTickCost() {
	if v.tickStart.IsZero() {
		return
	}
	if v.skipCost > 0 {
		v.skipCost--
		return
	}
	ms := float64(time.Since(v.tickStart).Microseconds()) / 1000
	if ms <= 0 {
		return
	}
	if v.tickCost == 0 {
		v.tickCost = ms
	} else {
		v.tickCost += (ms - v.tickCost) * 0.2
	}
}

// encoderKbps converts the target bitrate into the value handed to the
// encoder, which assumes the target frame rate: when the host can only
// produce fewer frames, the bitrate is raised by the same factor so each
// frame still gets bitrate / achieved-fps bits. The bytes on the wire stay
// at about the target bitrate.
func (v *hostVideo) encoderKbps(kbps, fps int) int {
	if v.bitrateFixed {
		// v1.27: an encoder that cannot change its bitrate at runtime
		// (Quick Sync) would be re-created, with a keyframe, every time the
		// measured capture rate moves the boost a step (every ~10 s while
		// the user works). Not worth it: it gets the plain target.
		return kbps
	}
	boost := 1.0
	if fps > 0 && v.tickCost > 0 {
		achievable := 1000 / v.tickCost
		if achievable < float64(fps) {
			boost = float64(fps) / achievable
		}
	}
	if boost > videoMaxRateBoost {
		boost = videoMaxRateBoost
	}
	// Quantize so small jitter does not touch the encoder.
	boost = float64(int(boost*4+0.5)) / 4
	if boost < 1 {
		boost = 1
	}
	// Hysteresis: the measured frame rate wobbles by a frame or two, so only
	// follow changes of at least half a step (or a return to 1x), and log at
	// most every videoBoostLogEvery unless the change is large.
	if v.rateBoost == 0 {
		v.rateBoost = 1
	}
	if d := boost - v.rateBoost; d >= 0.5 || d <= -0.5 || (boost == 1 && v.rateBoost != 1) {
		big := d >= 1 || d <= -1
		if big || time.Since(v.lastBoostLog) >= videoBoostLogEvery {
			v.h.logf("采集帧率约 %.0f fps（目标 %d），编码器码率按 %.2f 倍补偿，实际约 %d kbps",
				1000/v.tickCost, fps, boost, kbps)
			v.lastBoostLog = time.Now()
		}
		v.rateBoost = boost
	}
	boost = v.rateBoost
	k := int(float64(kbps)*boost + 0.5)
	if k > videoMaxKbps {
		k = videoMaxKbps
	}
	return k
}

// videoMaxRateBoost caps the frame-rate compensation (60 fps target at 15
// fps achieved).
const videoMaxRateBoost = 4.0

const videoBoostLogEvery = 30 * time.Second

// changed encodes a new picture.
func (v *hostVideo) changed(img *Image, forceKey bool, level int, ratio float64, fps int) (bool, error) {
	v.refine = videoRefineFrames
	v.flush = 8
	v.lastChange = time.Now()
	return v.encode(img, forceKey, level, ratio, fps)
}

// idle runs on ticks without a new picture: it honours a pending keyframe
// request, flushes frames the encoder buffered and refines the last picture.
// It reports whether the keyframe request was served.
func (v *hostVideo) idle(forceKey bool, level int, ratio float64, fps int) (keyDone bool, ok bool, err error) {
	if v.enc == nil {
		return false, true, nil
	}
	switch {
	case forceKey:
		ok, err = v.encode(nil, true, level, ratio, fps)
		return true, ok, err
	case v.hs.rfiPend.Load() != 0:
		// A lost frame on a static screen: send the recovery frame now.
		ok, err = v.encode(nil, false, level, ratio, fps)
		return false, ok, err
	case time.Since(v.lastChange) >= videoRefineDelay && (v.refine > 0 || (v.pending > 0 && v.flush > 0)):
		// Refinement, or a buffering encoder that needs more input to push
		// the last picture out.
		if v.refine > 0 {
			v.refine--
		} else {
			v.flush--
		}
		ok, err = v.encode(nil, false, level, ratio, fps)
		return false, ok, err
	}
	return false, true, nil
}

// writeVideo sends one MsgVideo and counts it for pacing like writeFrame.
// Over UDP the frame id is the same counter, so the viewer's cumulative
// acknowledgements cover frames it had to give up.
func (hs *hostSession) writeVideo(payload []byte) (uint32, error) {
	id := hs.framesSent.Add(1)
	hs.qos.onSend(id)
	if u := hs.udpState(); u != nil {
		if sent, err := u.sendVideo(id, payload); sent {
			if err != nil {
				u.stop("UDP 发送失败：" + err.Error())
				return id, hs.conn.WriteMsg(MsgVideo, payload)
			}
			return id, nil
		}
	}
	return id, hs.conn.WriteMsg(MsgVideo, payload)
}

// Reference frame invalidation (v1.18, borrowed from Sunshine / Moonlight).
//
// When the viewer loses a frame on the UDP channel it reports the lost frame
// ids (MsgRFI) instead of asking for a keyframe. If the encoder supports it
// (libx264 with an enlarged DPB, see ff_codec.c), the host makes it stop
// referencing the lost frame and everything after it; the next frame then
// references the newest frame the viewer did receive and is flagged
// videoFlagRecovery, so the viewer resumes after one ordinary-sized frame. A
// keyframe after every loss is several times larger and, on a link that is
// already dropping packets, often lost itself. Encoders that cannot do this
// (NVENC / AMF / Quick Sync through FFmpeg, Media Foundation) answer with a
// keyframe exactly as before.

// rfiHistory is how many sent frames keep their encoder sequence number.
const rfiHistory = 128

type rfiEntry struct {
	id  uint32
	seq int64
	ok  bool
}

// queueRFI records a viewer's request; the earliest lost frame wins when
// several arrive before the capture loop takes them.
func (hs *hostSession) queueRFI(first uint32) {
	for {
		cur := hs.rfiPend.Load()
		if cur != 0 && !newer(uint32(cur), first) {
			return // an earlier frame is already queued
		}
		if hs.rfiPend.CompareAndSwap(cur, 1<<32|uint64(first)) {
			return
		}
	}
}

func (hs *hostSession) takeRFI() (first uint32, ok bool) {
	v := hs.rfiPend.Swap(0)
	if v == 0 {
		return 0, false
	}
	return uint32(v), true
}

// rememberSent maps a sent frame id to the encoder's sequence number.
func (v *hostVideo) rememberSent(id uint32) {
	ri, ok := v.enc.(RefInvalidator)
	if !ok || !ri.CanInvalidate() {
		return
	}
	v.rfiLog[id%rfiHistory] = rfiEntry{id: id, seq: ri.LastSeq(), ok: true}
}

// applyRFI invalidates frame first and everything after it. false means the
// caller must send a keyframe instead.
func (v *hostVideo) applyRFI(first uint32) bool {
	ri, ok := v.enc.(RefInvalidator)
	if !ok || !ri.CanInvalidate() {
		return false
	}
	e := v.rfiLog[first%rfiHistory]
	if !e.ok || e.id != first || e.seq < 0 {
		return false
	}
	return ri.InvalidateFrom(e.seq)
}

// resetRFI forgets the sequence numbers of a closed encoder.
func (v *hostVideo) resetRFI() {
	for i := range v.rfiLog {
		v.rfiLog[i] = rfiEntry{}
	}
	v.rfiCarry = false
}

// noteRFI counts the outcome and logs it now and then.
func (v *hostVideo) noteRFI(done bool) {
	if done {
		v.rfiDone++
	} else {
		v.rfiKey++
	}
	if v.rfiDone+v.rfiKey == 1 || time.Since(v.rfiLogAt) >= 30*time.Second {
		v.rfiLogAt = time.Now()
		if done {
			v.h.logf("丢帧恢复：参考帧失效，从控制端已收到的帧继续编码，不发关键帧（累计成功 %d 次，改发关键帧 %d 次）", v.rfiDone, v.rfiKey)
		} else {
			v.h.logf("丢帧恢复：编码器「%s」不支持参考帧失效，改发关键帧（累计成功 %d 次，改发关键帧 %d 次）", v.enc.Name(), v.rfiDone, v.rfiKey)
		}
	}
}

// keyWaitOutputs is how many outputs a requested keyframe may lag behind
// (encoders that buffer a frame or two).
const keyWaitOutputs = 3

// nextHWCodec is the codec to try on hardware after the current one kept
// failing (v1.28): AV1 -> H.265 -> H.264, skipping codecs the viewer cannot
// decode or this machine cannot encode; 0 when there is none left.
func (v *hostVideo) nextHWCodec() byte {
	caps := v.h.opts.Video.EncoderCaps()
	try := func(c byte, bit uint8) byte {
		if v.viewerCaps&bit != 0 && caps&bit != 0 {
			return c
		}
		return 0
	}
	switch v.codec {
	case CodecAV1:
		if c := try(CodecH265, CodecCapH265); c != 0 {
			return c
		}
		return try(CodecH264, CodecCapH264)
	case CodecH265:
		return try(CodecH264, CodecCapH264)
	}
	return 0
}
