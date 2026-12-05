//go:build windows

package platform

import (
	"fmt"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"

	"mxpyrd/internal/platform/ffcodec"
	"mxpyrd/internal/platform/mfcodec"
	"mxpyrd/internal/session"
)

// VideoCodecs exposes the Media Foundation H.264 / H.265 codecs to the
// session package (session.VideoEncoderFactory and VideoDecoderFactory).
// Probing is lazy and cached; without Media Foundation (or in a build
// without cgo) both capability masks are zero and sessions stay on JPEG.
// av1MinCPUs is the fewest logical CPUs for decoding AV1 with dav1d.
const av1MinCPUs = 4

type VideoCodecs struct {
	once    sync.Once
	encCaps uint8
	decCaps uint8
	summary string
}

var (
	videoOnce  sync.Once
	videoCodec *VideoCodecs
)

// SystemVideoCodecs returns the process-wide codec registry.
func SystemVideoCodecs() *VideoCodecs {
	videoOnce.Do(func() { videoCodec = &VideoCodecs{} })
	return videoCodec
}

func (v *VideoCodecs) probe() {
	v.once.Do(func() {
		var ff string
		if ffcodec.Built {
			// libx264 always encodes H.264; H.265 needs a hardware encoder.
			// FFmpeg decodes both in software.
			v.encCaps |= session.CodecCapH264
			v.decCaps |= session.CodecCapH264 | session.CodecCapH265 | session.CodecCap444
			hw264, hw265, hwAV1 := ffcodec.HardwareEncoders(1), ffcodec.HardwareEncoders(2), ffcodec.HardwareEncoders(3)
			if len(hw265) > 0 {
				v.encCaps |= session.CodecCapH265
			}
			// AV1 (v1.25): encoded only by a graphics card, decoded by
			// dav1d on the CPU, so only offered with at least 4 threads.
			if len(hwAV1) > 0 {
				v.encCaps |= session.CodecCapAV1
			}
			av1Dec := "无"
			if ffcodec.HasAV1Decoder() {
				if runtime.NumCPU() >= av1MinCPUs {
					v.decCaps |= session.CodecCapAV1
					av1Dec = "dav1d"
				} else {
					av1Dec = fmt.Sprintf("dav1d（CPU 少于 %d 线程，不使用）", av1MinCPUs)
				}
			}
			ff = fmt.Sprintf("FFmpeg %s：H.264 硬件编码 %s，H.265 硬件编码 %s，AV1 硬件编码 %s，软件编码 libx264，AV1 解码 %s；",
				ffcodec.Version(), joinOrNone(hw264), joinOrNone(hw265), joinOrNone(hwAV1), av1Dec)
		}
		v.summary = ff
		if err := mfcodec.Available(); err != nil {
			v.summary = ff + "Media Foundation 不可用：" + err.Error()
			return
		}
		infos, err := mfcodec.Probe()
		if err != nil {
			v.summary = ff + "Media Foundation 不可用：" + err.Error()
			return
		}
		var enc, dec []string
		for _, in := range infos {
			if in.Codec != 1 && in.Codec != 2 {
				continue
			}
			bit := session.CodecCapH264
			if in.Codec == 2 {
				bit = session.CodecCapH265
			}
			label := fmt.Sprintf("%s%s", session.CodecName(byte(in.Codec)), map[bool]string{true: "硬件", false: "软件"}[in.HW])
			if in.Encoder {
				v.encCaps |= bit
				enc = appendUnique(enc, label)
			} else if !in.HW {
				// Decoding runs on synchronous (software / DXVA-less) MFTs only.
				v.decCaps |= bit
				dec = appendUnique(dec, label)
			}
		}
		v.summary = ff + fmt.Sprintf("Media Foundation 编码器：%s；解码器：%s", joinOrNone(enc), joinOrNone(dec))
	})
}

func appendUnique(list []string, s string) []string {
	for _, v := range list {
		if v == s {
			return list
		}
	}
	return append(list, s)
}

func joinOrNone(list []string) string {
	if len(list) == 0 {
		return "无"
	}
	return strings.Join(list, "、")
}

// Summary describes the available codecs for the log.
func (v *VideoCodecs) Summary() string {
	v.probe()
	return v.summary
}

// EncoderCaps implements session.VideoEncoderFactory.
func (v *VideoCodecs) EncoderCaps() uint8 {
	v.probe()
	return v.encCaps
}

// DecoderCaps implements session.VideoDecoderFactory.
func (v *VideoCodecs) DecoderCaps() uint8 {
	v.probe()
	return v.decCaps
}

// NewEncoderFull implements session.FullChromaEncoderFactory: with full set
// it tries a 4:4:4 FFmpeg encoder first (NVENC, then libx264 for H.264) and
// otherwise falls back to NewEncoder.
func (v *VideoCodecs) NewEncoderFull(codec byte, width, height, fps, kbps int, allowHW, full bool) (session.VideoEncoder, error) {
	if full && ffcodec.Built {
		ew, eh := (width+1)&^1, (height+1)&^1
		modes := []int{ffcodec.SoftwareOnly}
		if allowHW {
			modes = []int{ffcodec.HardwareOnly, ffcodec.SoftwareOnly}
		}
		for _, m := range modes {
			if m == ffcodec.SoftwareOnly && codec != session.CodecH264 {
				continue
			}
			if e, err := ffcodec.NewEncoderFull(int(codec), ew, eh, fps, kbps, m, true); err == nil {
				if e.FullChroma() {
					return &ffEncoder{e: e}, nil
				}
				e.Close()
			}
		}
	}
	return v.NewEncoder(codec, width, height, fps, kbps, allowHW)
}

// NewEncoder implements session.VideoEncoderFactory. Odd sizes are padded to
// even ones (NV12 needs them); the encoder replicates the edge pixels.
//
// Order: FFmpeg hardware (NVENC / AMF / Quick Sync), Media Foundation
// hardware, libx264, Media Foundation software.
// gpuEncode is the host's 「显存直编」 setting (v1.28, default off).
var gpuEncode atomic.Bool

// SetGPUEncode turns encoding straight from the captured texture on or off.
func SetGPUEncode(on bool) { gpuEncode.Store(on) }

// GPUEncodeEnabled implements session.GPUEncoderFactory.
func (v *VideoCodecs) GPUEncodeEnabled() bool { return ffcodec.Built && gpuEncode.Load() }

// NewEncoderGPU implements session.GPUEncoderFactory.
func (v *VideoCodecs) NewEncoderGPU(codec byte, width, height, fps, kbps int, dev uintptr) (session.VideoEncoder, error) {
	if !ffcodec.Built {
		return nil, fmt.Errorf("未编译 FFmpeg")
	}
	e, err := ffcodec.NewEncoderGPU(int(codec), width, height, fps, kbps, dev)
	if err != nil {
		return nil, err
	}
	return &ffEncoder{e: e}, nil
}

func (v *VideoCodecs) NewEncoder(codec byte, width, height, fps, kbps int, allowHW bool) (session.VideoEncoder, error) {
	ew, eh := (width+1)&^1, (height+1)&^1
	if codec == session.CodecAV1 {
		// AV1: FFmpeg hardware encoders only.
		if !ffcodec.Built || !allowHW {
			return nil, fmt.Errorf("AV1 只用显卡编码")
		}
		e, err := ffcodec.NewEncoder(int(codec), ew, eh, fps, kbps, ffcodec.HardwareOnly)
		if err != nil {
			return nil, err
		}
		return &ffEncoder{e: e}, nil
	}
	var errs []string
	if ffcodec.Built && allowHW {
		if e, err := ffcodec.NewEncoder(int(codec), ew, eh, fps, kbps, ffcodec.HardwareOnly); err == nil {
			return &ffEncoder{e: e}, nil
		} else {
			errs = append(errs, err.Error())
		}
	}
	if allowHW || !ffcodec.Built {
		e, err := mfcodec.NewEncoder(int(codec), ew, eh, fps, kbps, allowHW)
		if err == nil {
			if e.Hardware() || !ffcodec.Built || codec != session.CodecH264 {
				return &mfEncoder{e: e}, nil
			}
			// A Media Foundation software encoder: libx264 is much faster.
			e.Close()
		} else {
			errs = append(errs, "Media Foundation："+err.Error())
		}
	}
	if ffcodec.Built && codec == session.CodecH264 {
		e, err := ffcodec.NewEncoder(int(codec), ew, eh, fps, kbps, ffcodec.SoftwareOnly)
		if err == nil {
			return &ffEncoder{e: e}, nil
		}
		errs = append(errs, err.Error())
		if m, err2 := mfcodec.NewEncoder(int(codec), ew, eh, fps, kbps, false); err2 == nil {
			return &mfEncoder{e: m}, nil
		}
	}
	return nil, fmt.Errorf("%s", strings.Join(errs, "；"))
}

// hwDecode is the viewer's 「显卡解码」 setting (v1.27, default off); it
// applies to decoders opened from then on, i.e. the next connection.
var hwDecode atomic.Bool

// HWDecodeLog, when set, receives a line when the card decoder cannot open
// or hands pictures to the software path, with FFmpeg's own reason.
var HWDecodeLog func(string)

func hwLogf(format string, args ...interface{}) {
	f := HWDecodeLog
	if f == nil {
		return
	}
	s := fmt.Sprintf(format, args...)
	if l := strings.TrimSpace(ffcodec.TakeLog()); l != "" {
		s += "。FFmpeg：" + strings.ReplaceAll(l, "\n", " | ")
	}
	f(s)
}

// SetHardwareDecode turns graphics-card (D3D11VA) decoding on or off.
func SetHardwareDecode(on bool) { hwDecode.Store(on) }

// NewDecoder implements session.VideoDecoderFactory.
func (v *VideoCodecs) NewDecoder(codec byte, width, height int) (session.VideoDecoder, error) {
	if ffcodec.Built && hwDecode.Load() {
		_ = ffcodec.TakeLog()
		if d, err := ffcodec.NewHWDecoder(int(codec)); err == nil {
			return &ffDecoder{d: d, codec: codec, hw: true}, nil
		} else {
			hwLogf("显卡解码打不开（%v），改用软件解码", err)
		}
	}
	if ffcodec.Built {
		d, err := ffcodec.NewDecoder(int(codec))
		if err == nil {
			return &ffDecoder{d: d, codec: codec}, nil
		}
		if codec == session.CodecAV1 {
			return nil, err
		}
	}
	if codec == session.CodecAV1 {
		return nil, fmt.Errorf("没有 AV1 解码器")
	}
	d, err := mfcodec.NewDecoder(int(codec), (width+1)&^1, (height+1)&^1)
	if err != nil {
		return nil, err
	}
	return &mfDecoder{d: d}, nil
}

type mfEncoder struct {
	e *mfcodec.Encoder
}

func (m *mfEncoder) Encode(img *session.Image, forceKey bool) ([]byte, bool, error) {
	if img == nil {
		return m.e.Encode(nil, 0, 0, 0, forceKey)
	}
	stride := img.Stride
	if stride <= 0 {
		stride = img.Width * 4
	}
	return m.e.Encode(img.BGRA, stride, img.Width, img.Height, forceKey)
}

func (m *mfEncoder) SetBitrate(kbps int) error { return m.e.SetBitrate(kbps) }
func (m *mfEncoder) Name() string              { return m.e.Name() }
func (m *mfEncoder) Hardware() bool            { return m.e.Hardware() }
func (m *mfEncoder) Close()                    { m.e.Close() }

type mfDecoder struct {
	d *mfcodec.Decoder
}

func (m *mfDecoder) Decode(data []byte, dst *session.Bitmap) (bool, error) {
	return m.d.Decode(data, dst.BGRA, dst.Width*4, dst.Width, dst.Height)
}

func (m *mfDecoder) Name() string   { return m.d.Name() }
func (m *mfDecoder) Hardware() bool { return m.d.Hardware() }
func (m *mfDecoder) Close()         { m.d.Close() }

type ffEncoder struct {
	e *ffcodec.Encoder
}

func (f *ffEncoder) Encode(img *session.Image, forceKey bool) ([]byte, bool, error) {
	if f.e.GPU() {
		// v1.28: fed from the captured texture (0 re-encodes the last one).
		var tex uintptr
		if img != nil {
			if img.GPUTex == 0 {
				return nil, false, fmt.Errorf("显存直编收到内存画面")
			}
			tex = img.GPUTex
		}
		return f.e.EncodeGPU(tex, forceKey)
	}
	if img == nil {
		return f.e.Encode(nil, 0, 0, 0, forceKey)
	}
	stride := img.Stride
	if stride <= 0 {
		stride = img.Width * 4
	}
	return f.e.Encode(img.BGRA, stride, img.Width, img.Height, forceKey)
}

func (f *ffEncoder) SetBitrate(kbps int) error { return f.e.SetBitrate(kbps) }

// Reference frame invalidation, see session.RefInvalidator.
func (f *ffEncoder) CanInvalidate() bool           { return f.e.CanInvalidate() }
func (f *ffEncoder) LastSeq() int64                { return f.e.LastSeq() }
func (f *ffEncoder) InvalidateFrom(seq int64) bool { return f.e.InvalidateFrom(seq) }
func (f *ffEncoder) Name() string                  { return f.e.Name() }
func (f *ffEncoder) Hardware() bool                { return f.e.Hardware() }
func (f *ffEncoder) FullChroma() bool              { return f.e.FullChroma() }
func (f *ffEncoder) Close()                        { f.e.Close() }

// WithPresenter returns a decoder factory for one remote desktop tab whose
// graphics-card decoders draw straight onto p's window (v1.28). With p nil,
// the setting off or no FFmpeg it is v itself.
func (v *VideoCodecs) WithPresenter(p *GPUPresenter) session.VideoDecoderFactory {
	if p == nil || !ffcodec.Built {
		return v
	}
	return &presenterVideo{VideoCodecs: v, p: p}
}

type presenterVideo struct {
	*VideoCodecs
	p *GPUPresenter
}

func (pv *presenterVideo) NewDecoder(codec byte, width, height int) (session.VideoDecoder, error) {
	if failed, _ := pv.p.Failed(); hwDecode.Load() && !failed {
		_ = ffcodec.TakeLog()
		if d, err := ffcodec.NewHWDecoderOn(int(codec), pv.p.render); err == nil {
			return &ffDecoder{d: d, codec: codec, hw: true, pres: pv.p}, nil
		} else {
			hwLogf("显卡解码打不开（%v），改用软件解码", err)
		}
	}
	pv.p.active.Store(false)
	return pv.VideoCodecs.NewDecoder(codec, width, height)
}

type ffDecoder struct {
	d          *ffcodec.Decoder
	codec      byte
	pres       *GPUPresenter // v1.28: draws on the card; nil copies back
	drawNoted  bool
	drawLogged bool
	hw         bool // opened as a D3D11VA decoder
	hwErr      int  // consecutive errors on the card
	swPic      bool // the newest picture came out of the software path
	noted      bool // the software-path reason was logged
}

// ffHWMaxErrors: after this many failed pictures in a row the card decoder
// is replaced by the software one (v1.27).
const ffHWMaxErrors = 3

func (f *ffDecoder) Decode(data []byte, dst *session.Bitmap) (bool, error) {
	got, err := f.d.Decode(data, dst.BGRA, dst.Width*4, dst.Width, dst.Height)
	if got && f.pres != nil {
		on := f.d.Presented()
		f.pres.active.Store(on)
		if on && !f.drawLogged {
			f.drawLogged = true
			if l := HWDecodeLog; l != nil {
				l("画面由显卡直接绘制（D3D11）")
			}
		}
		if !on && !f.drawNoted {
			if failed, why := f.pres.Failed(); failed {
				f.drawNoted = true
				hwLogf("显卡绘制失败（%s），改为取回内存后绘制", why)
			}
		}
	}
	if got {
		f.swPic = !f.d.Hardware()
		if f.hw && f.swPic && !f.noted {
			f.noted = true
			hint := ""
			if f.codec != session.CodecAV1 {
				hint = "；开着「真彩」（4:4:4）时就会这样，关掉真彩即可用显卡解码"
			}
			hwLogf("显卡解码不支持这路画面（%s），改用软件解码%s", session.CodecName(f.codec), hint)
		}
	}
	if f.hw {
		if err == nil {
			f.hwErr = 0
		} else if f.hwErr++; f.hwErr >= ffHWMaxErrors {
			if sw, e2 := ffcodec.NewDecoder(int(f.codec)); e2 == nil {
				hwLogf("显卡解码连续出错（%v），改用软件解码", err)
				f.d.Close()
				f.d, f.hw, f.hwErr = sw, false, 0
				if f.pres != nil {
					f.pres.active.Store(false)
					f.pres = nil
				}
				// The caller asks for a keyframe on this error.
				return false, fmt.Errorf("显卡解码出错（%v），已改用软件解码", err)
			}
		}
	}
	return got, err
}

func (f *ffDecoder) Name() string { return f.d.Name() }

// ToleratesGaps: FFmpeg conceals lost H.264 / H.265 frames, see
// session.GapTolerantDecoder; with AV1 the viewer waits for a keyframe.
func (f *ffDecoder) ToleratesGaps() bool { return f.codec != session.CodecAV1 }
func (f *ffDecoder) Hardware() bool      { return f.hw && !f.swPic }
func (f *ffDecoder) Close()              { f.d.Close() }
