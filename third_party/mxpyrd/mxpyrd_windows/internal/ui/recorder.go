//go:build windows

package ui

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/lxn/walk"

	"mxpyrd/internal/platform/ffcodec"
)

// v1.25 session recording on the viewer: the received H.264 / H.265 / AV1
// frames go into MP4 files unchanged (no re-encoding), the remote sound as
// AAC. A new file starts when the picture size, the codec or its parameters
// (e.g. true colour switched) change.

// recordDir resolves [client] record_dir: empty means mxpy_rd_recordvideo in
// the working directory, falling back to %LOCALAPPDATA%\mxpy_rd like the
// logs; a relative path is relative to the working directory.
func recordDir(cfg string) (string, error) {
	if cfg != "" {
		dir := cfg
		if !filepath.IsAbs(dir) {
			if wd, err := os.Getwd(); err == nil {
				dir = filepath.Join(wd, dir)
			}
		}
		return dir, os.MkdirAll(dir, 0o755)
	}
	wd, err := os.Getwd()
	if err != nil {
		wd = "."
	}
	dir := filepath.Join(wd, "mxpy_rd_recordvideo")
	if err := os.MkdirAll(dir, 0o755); err == nil {
		return dir, nil
	}
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		return "", err
	}
	dir = filepath.Join(base, "mxpy_rd", "mxpy_rd_recordvideo")
	return dir, os.MkdirAll(dir, 0o755)
}

// safeName keeps letters, digits and CJK for a file name.
func safeName(s string) string {
	var b strings.Builder
	for _, r := range s {
		switch {
		case r == ' ' || r == '\t':
			continue
		case strings.ContainsRune(`\/:*?"<>|（）()`, r) || r < 32:
			b.WriteRune('_')
		default:
			b.WriteRune(r)
		}
	}
	out := strings.Trim(b.String(), "_.")
	if out == "" {
		out = "remote"
	}
	if len(out) > 60 {
		out = out[:60]
	}
	return out
}

type sessionRecorder struct {
	dir, name string
	audio     bool
	logf      func(string, ...interface{})

	mu       sync.Mutex
	cur      *ffcodec.Recorder
	codec    byte
	w, h     int
	extra    []byte
	segStart time.Time
	path     string
	files    []string
	failed   bool
	waiting  bool // a change needs the next keyframe
}

func newSessionRecorder(dir, peer string, audio bool, logf func(string, ...interface{})) *sessionRecorder {
	return &sessionRecorder{dir: dir, name: safeName(peer), audio: audio, logf: logf}
}

func (r *sessionRecorder) closeCur() {
	if r.cur == nil {
		return
	}
	if err := r.cur.Close(); err != nil {
		r.logf("录屏：%v（%s）", err, r.path)
	}
	r.cur = nil
	r.files = append(r.files, r.path)
}

func (r *sessionRecorder) open(codec byte, w, h int, key []byte) {
	base := filepath.Join(r.dir, r.name+"_"+time.Now().Format("20060102_150405"))
	path := base + ".mp4"
	for i := 2; ; i++ {
		if _, err := os.Stat(path); os.IsNotExist(err) {
			break
		}
		path = fmt.Sprintf("%s_%d.mp4", base, i)
	}
	rec, err := ffcodec.NewRecorder(path, int(codec), w, h, key, r.audio)
	if err != nil {
		if !r.failed {
			r.failed = true
			r.logf("录屏失败：%v（%s）", err, path)
		}
		return
	}
	r.cur, r.codec, r.w, r.h, r.path = rec, codec, w, h, path
	r.extra = ffcodec.Extradata(int(codec), key)
	r.segStart = time.Now()
	r.failed = false
	r.logf("录屏开始：%s", path)
}

// Video implements session.StreamRecorder.
func (r *sessionRecorder) Video(codec byte, key bool, w, h int, data []byte) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.cur != nil && (codec != r.codec || w != r.w || h != r.h) {
		r.closeCur()
	}
	if r.cur != nil && key {
		// Only a new profile (true colour switched) needs a new file. Other
		// parameter changes, such as the bitrate an encoder rebuilt with
		// (h264_qsv / av1_qsv), stay in one file: the keyframe carries its
		// own parameter sets (16:52 report: a rebuild split a recording).
		if ex := ffcodec.Extradata(int(codec), data); ex != nil && streamProfile(codec, ex) != streamProfile(codec, r.extra) {
			r.closeCur()
		}
	}
	if r.cur == nil {
		if !key {
			return
		}
		r.open(codec, w, h, data)
		if r.cur == nil {
			return
		}
	}
	if err := r.cur.Video(data, time.Since(r.segStart).Milliseconds(), key); err != nil {
		r.logf("录屏写入失败：%v，已停止这个文件", err)
		r.closeCur()
	}
}

// Audio implements session.StreamRecorder.
func (r *sessionRecorder) Audio(pcm []float32, frames int) {
	if !r.audio {
		return
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.cur != nil {
		r.cur.Audio(pcm, frames, time.Since(r.segStart).Milliseconds())
	}
}

// finish closes the current file and returns every file written.
func (r *sessionRecorder) finish() []string {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.closeCur()
	return r.files
}

func (t *remoteTab) updateRecText() {
	if t.recBtn == nil {
		return
	}
	if t.rec != nil {
		t.recBtn.SetText("● 录屏中")
	} else {
		t.recBtn.SetText("录屏")
	}
}

// startRecord starts recording. manual is a click on 录屏: a JPEG picture
// (nothing to record) is refused with a prompt. The automatic start runs
// before the codec is known and checks a few seconds later instead.
func (t *remoteTab) startRecord(manual bool) {
	if t.rec != nil {
		return
	}
	a := t.mgr.app
	if manual {
		c := t.getClient()
		msg := ""
		switch {
		case c == nil:
			msg = "还没有连上对方，连上后再点「录屏」。"
		case c.VideoCodec() == 0:
			msg = "当前画面是 JPEG，不能录屏。\n\n录屏需要视频编码（H.264 / H.265 / AV1）：请检查设置里的「画面编码」不是 JPEG，以及对方是不是太旧的版本。"
		}
		if msg != "" {
			a.logf("录屏：%s", strings.ReplaceAll(msg, "\n\n", ""))
			a.msgBox("main", "录屏", msg, walk.MsgBoxIconInformation|walk.MsgBoxOK)
			return
		}
	}
	dir, err := recordDir(a.recDir)
	if err != nil {
		a.logf("录屏目录不可用：%v", err)
		return
	}
	if !ffcodec.Built {
		a.logf("这个版本没有录屏功能（未带 FFmpeg）")
		return
	}
	t.rec = newSessionRecorder(dir, t.addr, a.recAudio, a.logf)
	t.updateRecText()
	c := t.getClient()
	if c != nil {
		c.SetRecorder(t.rec)
	}
	if !manual && c != nil {
		rec := t.rec
		time.AfterFunc(8*time.Second, func() {
			t.mgr.ui(func() {
				if t.rec == rec && t.getClient() == c && c.VideoCodec() == 0 && !rec.started() {
					a.logf("自动录屏：当前画面是 JPEG，不能录屏（需要 H.264 / H.265 / AV1），已取消")
					t.rec = nil
					t.updateRecText()
					c.SetRecorder(nil)
					rec.finish()
				}
			})
		})
	}
}

// started reports whether a file has been opened.
func (r *sessionRecorder) started() bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.cur != nil || len(r.files) > 0
}

func (t *remoteTab) stopRecord() {
	if t.rec == nil {
		return
	}
	rec := t.rec
	t.rec = nil
	t.updateRecText()
	if c := t.getClient(); c != nil {
		c.SetRecorder(nil)
	}
	files := rec.finish()
	a := t.mgr.app
	if len(files) == 0 {
		a.logf("录屏结束：没有录到画面（JPEG 画面不能录，需要 H.264 / H.265 / AV1）")
		return
	}
	var total int64
	for _, f := range files {
		if fi, err := os.Stat(f); err == nil {
			total += fi.Size()
		}
	}
	a.logf("录屏已保存：%d 个文件，共 %.1f MB，%s", len(files), float64(total)/(1<<20), files[len(files)-1])
}

// streamProfile reads the profile from codec parameters (Annex-B SPS for
// H.264 / H.265, the sequence header OBU for AV1); -1 when unknown. 4:4:4
// streams use their own profiles (H.264 High 4:4:4, H.265 RExt, AV1 High).
func streamProfile(codec byte, extra []byte) int {
	switch codec {
	case 1, 2: // H.264, H.265: first SPS after a start code
		for i := 0; i+3 < len(extra); i++ {
			if extra[i] != 0 || extra[i+1] != 0 || extra[i+2] != 1 {
				continue
			}
			n := extra[i+3:]
			if codec == 1 && len(n) >= 2 && n[0]&0x1f == 7 {
				return int(n[1])
			}
			// H.265: 2-byte NAL header (type 33 = SPS), 1 byte of ids, then
			// general_profile_space / tier / profile_idc.
			if codec == 2 && len(n) >= 4 && (n[0]>>1)&0x3f == 33 {
				return int(n[3] & 0x1f)
			}
		}
	case 3: // AV1: OBU header, optional size, then seq_profile (3 bits)
		if len(extra) < 2 || (extra[0]>>3)&0x0f != 1 {
			return -1
		}
		p := 1
		if extra[0]&0x04 != 0 { // extension byte
			p++
		}
		if extra[0]&0x02 != 0 { // leb128 size
			for p < len(extra) && extra[p]&0x80 != 0 {
				p++
			}
			p++
		}
		if p < len(extra) {
			return int(extra[p] >> 5)
		}
	}
	return -1
}
