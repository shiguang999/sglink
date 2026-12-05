package session

// Video decoding on the viewer side, see host_video.go for the host half.

import "time"

// videoMaxDecodeErrors is how many decode failures in a row make the viewer
// give up on video and ask the host for JPEG.
const videoMaxDecodeErrors = 5

// announceCodecs tells the host which video codecs this viewer decodes.
func (c *Client) announceCodecs() {
	if c.opts.Video == nil {
		return
	}
	mask, pref := ParseCodecPref(c.opts.Codec)
	if mask == 0 {
		c.logf("视频解码：已设置为 JPEG，不使用 H.264/H.265/AV1")
		return
	}
	caps := c.opts.Video.DecoderCaps() & mask
	if caps == 0 {
		c.logf("视频解码：本机没有可用的 H.264/H.265/AV1 解码器，使用 JPEG")
		return
	}
	if c.trueColor.Load() && c.opts.Video.DecoderCaps()&CodecCap444 != 0 {
		caps |= CodecCap444
	}
	c.logf("视频解码：本机可解码 %s，已通知被控端", CodecCapsString(caps))
	c.enqueueImportant(MsgCodecCaps, encodeCodecCaps(caps, pref))
}

// StreamRecorder receives the stream as the viewer shows it (v1.25 session
// recording): the encoded video frames that were decoded and shown, and the
// decoded remote sound. Video runs on the session's reader goroutine, Audio
// on the sound player's.
type StreamRecorder interface {
	Video(codec byte, key bool, width, height int, data []byte)
	Audio(pcm []float32, frames int)
}

type recBox struct{ r StreamRecorder }

func (c *Client) recorder() StreamRecorder {
	if b, ok := c.rec.Load().(recBox); ok {
		return b.r
	}
	return nil
}

// SetRecorder starts (r != nil) or stops recording. Starting asks the host
// for a keyframe so the file begins at once.
func (c *Client) SetRecorder(r StreamRecorder) {
	c.rec.Store(recBox{r})
	if r != nil {
		c.requestKey()
	}
}

// VideoCodec reports the codec of the picture being decoded: 0 while it is
// JPEG (or before the first video frame).
func (c *Client) VideoCodec() byte { return byte(c.codecNow.Load()) }

// SetTrueColor switches 4:4:4 ("true colour") on or off during a session;
// the host restarts its encoder. Hosts before v1.25 ignore it.
func (c *Client) SetTrueColor(on bool) {
	if c.trueColor.Swap(on) == on {
		return
	}
	c.announceCodecs()
}

// giveUpVideo closes the decoder and asks the host to return to JPEG.
func (c *Client) giveUpVideo(reason string) {
	c.logf("视频解码不可用，回退 JPEG：%s", reason)
	c.closeVideo()
	c.videoOff = true
	c.enqueueImportant(MsgCodecCaps, encodeCodecCaps(0, CodecJPEG))
}

func (c *Client) closeVideo() {
	c.codecNow.Store(0)
	if c.vdec != nil {
		c.vdec.Close()
		c.vdec = nil
	}
	c.statsMu.Lock()
	c.decName, c.decHW = "", false
	c.statsMu.Unlock()
}

func (c *Client) handleCodecInfo(payload []byte) {
	ci, err := decodeCodecInfo(payload)
	if err != nil {
		return
	}
	if ci.Codec == CodecJPEG {
		c.logf("被控端画面编码：JPEG")
		c.closeVideo()
		return
	}
	c.logf("被控端画面编码：%s（%s编码器「%s」）", CodecName(ci.Codec), hwLabel(ci.Hardware), ci.Name)
}

func (c *Client) handleVideo(payload []byte) {
	if c.opts.Video == nil || c.videoOff {
		return
	}
	v, err := decodeVideo(payload)
	if err != nil {
		// Dropped silently before v1.25 test4, which hid AV1 frames being
		// refused here (the picture stayed on the first JPEG frame).
		if !c.badVideoLogged {
			c.badVideoLogged = true
			c.logf("收到无法使用的画面数据，已丢弃：%v", err)
		}
		return
	}

	if c.vdec == nil || c.vdecCodec != v.Codec {
		c.closeVideo()
		dec, err := c.opts.Video.NewDecoder(v.Codec, v.Width, v.Height)
		if err != nil {
			c.giveUpVideo("无法创建 " + CodecName(v.Codec) + " 解码器：" + err.Error())
			return
		}
		c.vdec, c.vdecCodec = dec, v.Codec
		c.codecNow.Store(int32(v.Codec))
		c.statsMu.Lock()
		c.decName, c.decHW = dec.Name(), dec.Hardware()
		c.statsMu.Unlock()
		c.waitKey = true
		c.decErrs = 0
		c.logf("视频解码：%s，%s解码器「%s」", CodecName(v.Codec), hwLabel(dec.Hardware()), dec.Name())
	}

	if c.waitKey {
		if !v.Key {
			// A delta frame without its reference would only draw garbage.
			return
		}
		c.waitKey = false
		c.rfiWait = false
	}
	recovering := false
	if c.rfiWait && (v.Key || v.Recovery) {
		recovering = !v.Key
		c.rfiRecovered(v.Key)
	}
	// While waiting for the recovery frame, frames are still decoded (the
	// decoder's reference buffer must follow the host's) but not shown:
	// they may reference the lost frame.
	hidden := c.rfiWait

	if c.frame == nil || c.frame.Width != v.Width || c.frame.Height != v.Height {
		c.frame = &Bitmap{Width: v.Width, Height: v.Height, BGRA: make([]byte, v.Width*v.Height*4)}
	}
	decStart := time.Now()
	got, err := c.vdec.Decode(v.Data, c.frame)
	c.decTimer.add(time.Since(decStart))
	if err != nil {
		c.decErrs++
		if c.decErrs >= videoMaxDecodeErrors {
			c.giveUpVideo(err.Error())
			return
		}
		if c.decErrs == 1 {
			c.logf("视频解码失败: %v，请求关键帧", err)
		}
		c.waitKey = true
		c.rfiWait = false
		c.requestKey()
		return
	}
	c.decErrs = 0
	// v1.27: a graphics-card decoder may fall back to software (or the
	// card may hand a stream it cannot decode to FFmpeg's software path).
	if n, hw := c.vdec.Name(), c.vdec.Hardware(); n != c.decName || hw != c.decHW {
		c.statsMu.Lock()
		c.decName, c.decHW = n, hw
		c.statsMu.Unlock()
		c.logf("视频解码改为：%s解码器「%s」", hwLabel(hw), n)
	}
	c.bytes.Add(uint64(len(payload)))
	if r := c.recorder(); r != nil && !hidden && (got || !recovering) {
		// Recorded exactly as shown: frames that may reference a lost one
		// stay out of the file just as they stay off the screen.
		r.Video(v.Codec, v.Key, v.Width, v.Height, v.Data)
	}
	if !got && recovering {
		// FFmpeg loses the picture order when the lost frames span the
		// encoder's frame_num wrap and then holds pictures back; a
		// keyframe resets it (see rfi_windows_test.go).
		c.rfiTimeouts++
		c.waitKey = true
		c.requestKeyThrottled()
		return
	}
	if !got || hidden {
		return
	}
	c.frames.Add(1)
	c.statsMu.Lock()
	c.width, c.height = v.Width, v.Height
	c.statsMu.Unlock()
	if c.opts.OnFrame != nil {
		c.opts.OnFrame(c.frame, nil)
	}
}
