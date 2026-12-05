package mxpyrdcore

// Android as the controlled side (v0.4.0): the phone shares its screen with a
// desktop viewer. The app captures the screen with MediaProjection and pushes
// RGBA frames here (PushFrame); this file turns them into a
// session.ScreenSource, runs a session.Host on the LAN port and, when a
// server is set, on the phone's ID, and hands the viewer's mouse and keys
// back to the app (HostListener), which replays them through an
// accessibility service. H.264 is encoded by MediaCodec through
// HostListener.EncodeFrame; without it the host streams JPEG tiles.

import (
	"bytes"
	"crypto/rand"
	"errors"
	"fmt"
	"net"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/session"
	"mxpyrd/internal/transport"
)

// Host states passed to HostListener.OnHostState.
const (
	HostStopped  = 0
	HostStarting = 1
	HostRunning  = 2 // LAN listening; ID online when a server is set
	HostError    = 3
)

// Pointer actions passed to HostListener.OnPointer.
const (
	PointerMove = 0
	PointerDown = 1
	PointerUp   = 2
)

// HostListener is implemented by the app. Methods are called from Go
// goroutines.
type HostListener interface {
	OnHostState(state int, message string)
	// OnHostID reports this phone's ID (assigned or confirmed by the server).
	OnHostID(id string)
	// OnHostClient reports a viewer connecting or leaving.
	OnHostClient(name string, connected bool)
	OnHostLog(message string)

	// OnPointer is the viewer's pointer over the shared screen, x / y in
	// 0..65535; button 0 left, 1 right, 2 middle (only for down / up).
	OnPointer(action, button, x, y int)
	// OnWheel scrolls at the last pointer position; delta 120 = one notch up.
	OnWheel(delta int)
	// OnKey is one Windows virtual-key transition.
	OnKey(vk int, down bool)
	// OnReleaseAll ends any gesture in progress (viewer left, focus lost).
	OnReleaseAll()

	// EncoderOpen prepares a MediaCodec H.264 encoder for width x height
	// I420 frames and returns false when the device has none.
	EncoderOpen(width, height, fps, kbps int) bool
	// EncodeFrame feeds one I420 frame (Y, then U, then V, no padding) and
	// returns the Annex-B output available now (may be empty).
	EncodeFrame(i420 []byte, forceKey bool) []byte
	EncoderBitrate(kbps int)
	EncoderClose()
}

// HostOptions configure HostService.Start.
type HostOptions struct {
	Password string
	// LANPort is the TCP port for LAN viewers (0 = 9527, -1 = no LAN).
	LANPort int
	// Server, Token, ServerKey, Mode, STUN as in Options; Server empty means
	// LAN only.
	Server    string
	Token     string
	ServerKey string
	Mode      string
	STUN      string
	// DeviceKey is NewDeviceKey's output, kept by the app. ID is the ID
	// this phone had last time (empty on first start).
	DeviceKey string
	ID        string
	// AllowControl lets viewers send input (needs the accessibility
	// service); false = view only.
	AllowControl bool
	// Codec: auto (H.264 when MediaCodec works) or jpeg.
	Codec string
}

// NewHostOptions returns defaults.
func NewHostOptions() *HostOptions {
	return &HostOptions{Mode: "auto", AllowControl: true, Codec: "auto"}
}

// NewDeviceKey makes a device identity for the ID server (save it).
func NewDeviceKey() string { return transport.DeviceKeyHex(transport.NewDeviceKey()) }

// NewHostPassword makes a random 8 character access password.
func NewHostPassword() string {
	const chars = "abcdefghjkmnpqrstuvwxyz23456789"
	var r [8]byte
	_, _ = rand.Read(r[:])
	var b strings.Builder
	for _, v := range r {
		b.WriteByte(chars[int(v)%len(chars)])
	}
	return b.String()
}

// HostService shares this phone's screen.
type HostService struct {
	l   HostListener
	src *pushSource

	mu     sync.Mutex
	host   *session.Host
	merged *hostnet.Merged
	pub    *transport.Listener
	id     string
	lan    string
}

// NewHostService creates a stopped service.
func NewHostService(l HostListener) *HostService {
	return &HostService{l: l, src: &pushSource{}}
}

func (s *HostService) logf(format string, args ...interface{}) {
	s.l.OnHostLog(fmt.Sprintf(format, args...))
}

// PushFrame hands the newest screen picture over (RGBA as ImageReader
// delivers it; stride in bytes). Old frames are dropped.
func (s *HostService) PushFrame(width, height, stride int, rgba []byte) {
	s.src.push(width, height, stride, rgba)
}

// SetScreenSize tells the real display size (pointer coordinates refer to
// it); called before the first frame and after rotation.
func (s *HostService) SetScreenSize(width, height int) { s.src.setSize(width, height) }

// SetAllowControl switches view-only on or off while running.
func (s *HostService) SetAllowControl(v bool) {
	s.mu.Lock()
	h := s.host
	s.mu.Unlock()
	if h != nil {
		h.SetAllowControl(v)
	}
}

// SetPassword changes the access password while running.
func (s *HostService) SetPassword(p string) {
	s.mu.Lock()
	h := s.host
	s.mu.Unlock()
	if h != nil && p != "" {
		h.SetPassword(p)
	}
}

// Kick disconnects the current viewer.
func (s *HostService) Kick() {
	s.mu.Lock()
	h := s.host
	s.mu.Unlock()
	if h != nil {
		h.Kick()
	}
}

// LANAddr is "ip:port" of the LAN listener ("" when off).
func (s *HostService) LANAddr() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.lan
}

// Online reports whether the ID is registered with the server.
func (s *HostService) Online() bool {
	s.mu.Lock()
	p := s.pub
	s.mu.Unlock()
	return p != nil && p.Online()
}

// Start begins sharing; progress arrives through OnHostState.
func (s *HostService) Start(opts *HostOptions) {
	if opts == nil {
		opts = NewHostOptions()
	}
	opt := *opts
	go s.start(opt)
}

func (s *HostService) start(o HostOptions) {
	s.Stop()
	s.l.OnHostState(HostStarting, "正在启动…")
	if strings.TrimSpace(o.Password) == "" {
		s.l.OnHostState(HostError, "访问密码不能为空")
		return
	}
	hopts := session.HostOptions{
		Mobile:       true,
		Password:     o.Password,
		AllowControl: o.AllowControl,
		Logf:         s.logf,
		Codec:        o.Codec,
		OnViewer: func(v session.ViewerInfo, remote string, connected bool) {
			name := v.Name
			if name == "" {
				name = remote
			}
			s.l.OnHostClient(name, connected)
		},
	}
	if !strings.EqualFold(strings.TrimSpace(o.Codec), "jpeg") {
		hopts.Video = &mcFactory{l: s.l, logf: s.logf}
	}
	h := session.NewHost(s.src, &sinkToApp{l: s.l, src: s.src}, hopts)
	merged := hostnet.NewMerged()
	merged.OnLost = func(ln net.Listener, err error) { s.logf("连接入口已断开: %v", err) }

	var lanAddr string
	if o.LANPort >= 0 {
		port := o.LANPort
		if port == 0 {
			port = 9527
		}
		ln, err := net.Listen("tcp", fmt.Sprintf(":%d", port))
		if err != nil {
			s.logf("局域网端口 %d 打开失败: %v", port, err)
		} else {
			merged.Add(ln)
			lanAddr = fmt.Sprintf("%s:%d", localIP(), port)
		}
	}

	var pub *transport.Listener
	id := strings.TrimSpace(o.ID)
	if strings.TrimSpace(o.Server) != "" {
		mode, err := transport.ParseMode(o.Mode)
		if err != nil || !mode.Public() {
			mode = transport.ModeAuto
		}
		if id == "" {
			id = hostnet.NewID()
		}
		cfg := transport.Config{Mode: mode, Server: strings.TrimSpace(o.Server), Room: id,
			Token: strings.TrimSpace(o.Token), AccessKey: strings.TrimSpace(o.ServerKey)}
		for _, x := range strings.FieldsFunc(o.STUN, func(r rune) bool { return r == ',' || r == ';' || r == ' ' }) {
			cfg.STUN = append(cfg.STUN, x)
		}
		if k, kerr := transport.ParseDeviceKey(strings.TrimSpace(o.DeviceKey)); kerr == nil {
			cfg.DeviceKey = k
		}
		cfg.OnID = func(nid string) {
			s.mu.Lock()
			s.id = nid
			s.mu.Unlock()
			s.l.OnHostID(nid)
		}
		p, err := transport.Listen(cfg, transport.Logf(s.logf))
		if err != nil {
			s.logf("注册到服务器失败: %v", err)
			if lanAddr == "" {
				merged.Close()
				s.l.OnHostState(HostError, "注册到服务器失败："+err.Error())
				return
			}
			s.l.OnHostState(HostRunning, "服务器注册失败，只能局域网连接："+err.Error())
		} else {
			pub = p
			merged.Add(p)
			s.mu.Lock()
			if s.id == "" {
				s.id = id
			}
			id = s.id
			s.mu.Unlock()
			s.l.OnHostID(id)
		}
	} else if lanAddr == "" {
		s.l.OnHostState(HostError, "局域网端口打不开，也没有设置服务器")
		return
	}

	if err := h.Serve(merged); err != nil {
		merged.Close()
		s.l.OnHostState(HostError, err.Error())
		return
	}
	s.mu.Lock()
	s.host, s.merged, s.pub, s.lan = h, merged, pub, lanAddr
	s.mu.Unlock()
	msg := "正在共享"
	if pub != nil {
		msg += "，ID " + hostnet.FormatID(id)
	}
	if lanAddr != "" {
		msg += "，局域网 " + lanAddr
	}
	s.logf("%s", msg)
	s.l.OnHostState(HostRunning, msg)
}

// Stop ends sharing and disconnects the viewer.
func (s *HostService) Stop() {
	s.mu.Lock()
	h, m := s.host, s.merged
	s.host, s.merged, s.pub, s.lan = nil, nil, nil, ""
	s.mu.Unlock()
	if h == nil {
		return
	}
	h.Stop()
	if m != nil {
		m.Close()
	}
	s.l.OnReleaseAll()
	s.l.OnHostState(HostStopped, "已停止共享")
}

func localIP() string {
	c, err := net.Dial("udp", "223.5.5.5:53")
	if err != nil {
		return "127.0.0.1"
	}
	defer c.Close()
	if a, ok := c.LocalAddr().(*net.UDPAddr); ok {
		return a.IP.String()
	}
	return "127.0.0.1"
}

// --- screen source ----------------------------------------------------------

type pushSource struct {
	mu      sync.Mutex
	w, h    int    // pushed frame size (even)
	bgra    []byte // newest frame, compact BGRA
	seq     uint64
	sw, sh  int // real display size
	sent    uint64
	lastW   int
	last    *session.Image // last image returned (scaled)
	repeats int
	lastAt  time.Time

	// Viewer pointer, so the viewer draws its cursor where it points
	// instead of a default arrow parked at the top-left corner.
	curX, curY int
	curSet     bool
}

func (p *pushSource) setPointer(nx, ny int) {
	p.mu.Lock()
	p.curX, p.curY, p.curSet = nx, ny, true
	p.mu.Unlock()
}

func (p *pushSource) setSize(w, h int) {
	p.mu.Lock()
	p.sw, p.sh = w, h
	p.mu.Unlock()
}

func (p *pushSource) push(w, h, stride int, rgba []byte) {
	w &^= 1
	h &^= 1
	if w <= 0 || h <= 0 || stride < w*4 || len(rgba) < stride*(h-1)+w*4 {
		return
	}
	buf := make([]byte, w*h*4)
	for y := 0; y < h; y++ {
		src := rgba[y*stride : y*stride+w*4]
		dst := buf[y*w*4 : (y+1)*w*4]
		for x := 0; x < len(src); x += 4 {
			dst[x], dst[x+1], dst[x+2], dst[x+3] = src[x+2], src[x+1], src[x], 255
		}
	}
	p.mu.Lock()
	p.w, p.h, p.bgra = w, h, buf
	p.seq++
	p.mu.Unlock()
}

func (p *pushSource) Size() (int, int) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.sw > 0 && p.sh > 0 {
		return p.sw, p.sh
	}
	if p.w > 0 {
		return p.w, p.h
	}
	return 1080, 1920
}

func (p *pushSource) Monitors() []session.Monitor {
	w, h := p.Size()
	return []session.Monitor{{X: 0, Y: 0, Width: w, Height: h, Primary: true}}
}

// Cursor follows the viewer's own pointer. Before the first move it is
// reported hidden off the origin, so the viewer gets one explicit "hidden"
// message instead of keeping an arrow at (0, 0).
func (p *pushSource) Cursor() session.Cursor {
	p.mu.Lock()
	defer p.mu.Unlock()
	if !p.curSet {
		return session.Cursor{Visible: false, NX: 65535, NY: 65535, Shape: session.CursorHidden}
	}
	return session.Cursor{Visible: true, NX: uint16(clamp16(p.curX)), NY: uint16(clamp16(p.curY)), Shape: session.CursorArrow}
}

func clamp16(v int) int {
	if v < 0 {
		return 0
	}
	if v > 65535 {
		return 65535
	}
	return v
}

func (p *pushSource) Capture(maxWidth, monitor int) (*session.Image, error) {
	img, _, _, err := p.CaptureDirty(maxWidth, monitor)
	if err == nil && img == nil {
		p.mu.Lock()
		img = p.last
		p.mu.Unlock()
	}
	return img, err
}

// CaptureDirty returns nil (with native=true) when no new frame arrived
// since the last call, otherwise the frame with the 64 px tiles that changed.
func (p *pushSource) CaptureDirty(maxWidth, monitor int) (*session.Image, []session.DirtyRect, bool, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.bgra == nil {
		return nil, nil, false, errors.New("等待手机画面（请在手机上允许录屏）")
	}
	if p.seq == p.sent && p.last != nil && maxWidth == p.lastW {
		// A static screen sends no frames. Repeat the last picture a couple
		// of times after a pause so a viewer that switched from JPEG to
		// video (or lost a frame) gets a complete picture without waiting
		// for the screen to change.
		if p.repeats < 3 && time.Since(p.lastAt) >= 700*time.Millisecond {
			p.repeats++
			p.lastAt = time.Now()
			return p.last, []session.DirtyRect{{X: 0, Y: 0, W: p.last.Width, H: p.last.Height}}, true, nil
		}
		return nil, nil, true, nil
	}
	p.repeats = 0
	p.lastAt = time.Now()
	p.sent = p.seq
	p.lastW = maxWidth
	img := scaleBGRA(p.bgra, p.w, p.h, maxWidth)
	var rects []session.DirtyRect
	if p.last == nil || p.last.Width != img.Width || p.last.Height != img.Height {
		rects = []session.DirtyRect{{X: 0, Y: 0, W: img.Width, H: img.Height}}
	} else {
		rects = diffTiles(p.last, img)
	}
	p.last = img
	if len(rects) == 0 {
		return nil, nil, true, nil
	}
	return img, rects, true, nil
}

func scaleBGRA(src []byte, w, h, maxWidth int) *session.Image {
	if maxWidth <= 0 || maxWidth >= w {
		return &session.Image{Width: w, Height: h, Stride: w * 4, BGRA: src}
	}
	nw := maxWidth &^ 1
	nh := (h * nw / w) &^ 1
	if nw < 2 || nh < 2 {
		return &session.Image{Width: w, Height: h, Stride: w * 4, BGRA: src}
	}
	dst := make([]byte, nw*nh*4)
	xs := make([]int, nw)
	for x := range xs {
		xs[x] = (x * w / nw) * 4
	}
	for y := 0; y < nh; y++ {
		row := src[(y*h/nh)*w*4:]
		d := dst[y*nw*4:]
		for x, sx := range xs {
			copy(d[x*4:x*4+4], row[sx:sx+4])
		}
	}
	return &session.Image{Width: nw, Height: nh, Stride: nw * 4, BGRA: dst}
}

const tile = 64

func diffTiles(a, b *session.Image) []session.DirtyRect {
	var out []session.DirtyRect
	for ty := 0; ty < b.Height; ty += tile {
		th := tile
		if ty+th > b.Height {
			th = b.Height - ty
		}
		for tx := 0; tx < b.Width; tx += tile {
			tw := tile
			if tx+tw > b.Width {
				tw = b.Width - tx
			}
			for y := ty; y < ty+th; y++ {
				o := y*b.Stride + tx*4
				if !bytes.Equal(a.BGRA[o:o+tw*4], b.BGRA[o:o+tw*4]) {
					out = append(out, session.DirtyRect{X: tx, Y: ty, W: tw, H: th})
					break
				}
			}
		}
	}
	return out
}

// --- input ------------------------------------------------------------------

type sinkToApp struct {
	l      HostListener
	src    *pushSource
	x, y   int
	downed [3]bool
}

func (k *sinkToApp) MouseMove(nx, ny int) {
	k.x, k.y = nx, ny
	if k.src != nil {
		k.src.setPointer(nx, ny)
	}
	k.l.OnPointer(PointerMove, 0, nx, ny)
}

func (k *sinkToApp) MouseButton(button int, down bool) {
	if button < 0 || button > 2 {
		return
	}
	k.downed[button] = down
	a := PointerUp
	if down {
		a = PointerDown
	}
	k.l.OnPointer(a, button, k.x, k.y)
}

func (k *sinkToApp) MouseWheel(delta int) { k.l.OnWheel(delta) }

func (k *sinkToApp) Key(vk, scan uint16, extended, down bool) { k.l.OnKey(int(vk), down) }

func (k *sinkToApp) ReleaseAll() {
	k.downed = [3]bool{}
	k.l.OnReleaseAll()
}

// --- H.264 through MediaCodec ---------------------------------------------

type mcFactory struct {
	l      HostListener
	logf   func(string, ...interface{})
	broken atomic.Bool
}

func (f *mcFactory) EncoderCaps() uint8 {
	if f.broken.Load() {
		return 0
	}
	return session.CodecCapH264
}

func (f *mcFactory) NewEncoder(codec byte, width, height, fps, kbps int, allowHW bool) (session.VideoEncoder, error) {
	if codec != session.CodecH264 || !allowHW || f.broken.Load() {
		return nil, errors.New("手机只支持 MediaCodec H.264 硬件编码")
	}
	// Many MediaCodec encoders want 16-aligned sizes; the stream is padded
	// and the viewer crops it to the picture size.
	ew, eh := (width+15)&^15, (height+15)&^15
	if !f.l.EncoderOpen(ew, eh, fps, kbps) {
		f.broken.Store(true)
		return nil, errors.New("MediaCodec H.264 编码器打开失败")
	}
	buf := make([]byte, ew*eh*3/2)
	for i := range buf {
		if i < ew*eh {
			buf[i] = 16
		} else {
			buf[i] = 128
		}
	}
	return &mcEncoder{f: f, w: width &^ 1, h: height &^ 1, ew: ew, eh: eh, buf: buf}, nil
}

type mcEncoder struct {
	f      *mcFactory
	w, h   int // picture
	ew, eh int // encoder (16-aligned)
	buf    []byte
	have   bool
}

func (e *mcEncoder) Encode(img *session.Image, forceKey bool) ([]byte, bool, error) {
	if img != nil {
		if img.Width < e.w || img.Height < e.h {
			return nil, false, fmt.Errorf("画面尺寸变了（%dx%d → %dx%d）", e.w, e.h, img.Width, img.Height)
		}
		bgraToI420(img, e.w, e.h, e.ew, e.eh, e.buf)
		e.have = true
	}
	if !e.have {
		return nil, false, nil
	}
	out := e.f.l.EncodeFrame(e.buf, forceKey)
	if len(out) == 0 {
		return nil, false, nil
	}
	return out, hasIDR(out), nil
}

func (e *mcEncoder) SetBitrate(kbps int) error { e.f.l.EncoderBitrate(kbps); return nil }
func (e *mcEncoder) Name() string              { return "MediaCodec H.264" }
func (e *mcEncoder) Hardware() bool            { return true }
func (e *mcEncoder) Close()                    { e.f.l.EncoderClose() }

// hasIDR reports whether an Annex-B access unit holds an IDR slice.
func hasIDR(b []byte) bool {
	for i := 0; i+3 < len(b); i++ {
		if b[i] == 0 && b[i+1] == 0 && b[i+2] == 1 {
			if b[i+3]&0x1f == 5 {
				return true
			}
			i += 2
		}
	}
	return false
}

// bgraToI420 converts the top-left w x h of img (BT.601 limited range) into
// an ew x eh I420 buffer dst = Y | U | V; the padding is left as it is.
func bgraToI420(img *session.Image, w, h, ew, eh int, dst []byte) {
	yp := dst[:ew*eh]
	up := dst[ew*eh : ew*eh+ew*eh/4]
	vp := dst[ew*eh+ew*eh/4:]
	for y := 0; y < h; y++ {
		row := img.BGRA[y*img.Stride:]
		yr := yp[y*ew:]
		for x := 0; x < w; x++ {
			b, g, r := int(row[x*4]), int(row[x*4+1]), int(row[x*4+2])
			yr[x] = byte((66*r+129*g+25*b+128)>>8 + 16)
		}
	}
	cw, cs := w/2, ew/2
	for y := 0; y < h/2; y++ {
		r0 := img.BGRA[(2*y)*img.Stride:]
		r1 := img.BGRA[(2*y+1)*img.Stride:]
		for x := 0; x < cw; x++ {
			o := x * 8
			b := int(r0[o]) + int(r0[o+4]) + int(r1[o]) + int(r1[o+4])
			g := int(r0[o+1]) + int(r0[o+5]) + int(r1[o+1]) + int(r1[o+5])
			r := int(r0[o+2]) + int(r0[o+6]) + int(r1[o+2]) + int(r1[o+6])
			b, g, r = b/4, g/4, r/4
			up[y*cs+x] = byte((-38*r-74*g+112*b+128)>>8 + 128)
			vp[y*cs+x] = byte((112*r-94*g-18*b+128)>>8 + 128)
		}
	}
}
