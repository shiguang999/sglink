//go:build windows

package ui

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"sync"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"

	"mxpyrd/internal/session"
)

// While the temporary system service hosts this computer, connections are
// answered by the agent (SYSTEM, console session), not by the window. Like
// RustDesk's service and its connection manager window, the agent pushes the
// connection state to the window over named pipes, and the window's corner
// panel sends 只看不控 / 声音 / 断开 back. Two one-way pipes, so a blocking
// read never holds up a write on the same handle. Only SYSTEM and the user
// who started the service may open them.

// agentState is what the agent tells the window.
type agentState struct {
	On           bool               `json:"on"`
	Remote       string             `json:"remote,omitempty"`
	Viewer       session.ViewerInfo `json:"viewer"`
	ViewOnly     bool               `json:"view_only"`
	AudioOK      bool               `json:"audio_ok"`
	Audio        bool               `json:"audio"`
	Privacy      bool               `json:"privacy"`
	PrivacyBlock bool               `json:"privacy_block"`
}

// agentCmd is what the window's panel asks of the agent.
type agentCmd struct {
	C  string `json:"c"` // view_only, audio, kick
	On bool   `json:"on,omitempty"`
}

func agentPipeName(windowPID int) string {
	return fmt.Sprintf(`\\.\pipe\mxpyrd-panel-%d`, windowPID)
}

// ---- agent side ----

type agentPipe struct {
	base string
	sa   *windows.SecurityAttributes
	logf func(string, ...interface{})
	host *session.Host

	mu     sync.Mutex
	st     agentState
	out    *os.File
	outBad chan struct{}
}

// startAgentPipe serves the pipes for the window; host is set later with
// setHost. It does nothing without a name or an owner.
func startAgentPipe(base, ownerSID string, logf func(string, ...interface{})) *agentPipe {
	if base == "" || ownerSID == "" {
		return nil
	}
	sd, err := windows.SecurityDescriptorFromString("D:P(A;;GA;;;SY)(A;;GA;;;" + ownerSID + ")")
	if err != nil {
		logf("连接浮窗通道：安全描述符无效：%v", err)
		return nil
	}
	sa := &windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(*sa))
	return &agentPipe{base: base, sa: sa, logf: logf}
}

func (p *agentPipe) run(host *session.Host) {
	if p == nil {
		return
	}
	p.host = host
	go p.serve(p.base+"-ev", windows.PIPE_ACCESS_OUTBOUND, p.serveEvents)
	go p.serve(p.base+"-cmd", windows.PIPE_ACCESS_INBOUND, p.serveCmds)
}

// serve accepts one window at a time on one pipe, forever.
func (p *agentPipe) serve(name string, access uint32, handle func(*os.File)) {
	n, err := windows.UTF16PtrFromString(name)
	if err != nil {
		return
	}
	failures := 0
	for {
		h, err := windows.CreateNamedPipe(n,
			access|windows.FILE_FLAG_FIRST_PIPE_INSTANCE,
			windows.PIPE_TYPE_BYTE|windows.PIPE_WAIT|windows.PIPE_REJECT_REMOTE_CLIENTS,
			1, 4096, 4096, 0, p.sa)
		if err != nil {
			failures++
			if failures == 1 {
				p.logf("连接浮窗通道 %s 创建失败：%v", name, err)
			}
			time.Sleep(time.Second)
			continue
		}
		failures = 0
		if err := windows.ConnectNamedPipe(h, nil); err != nil && err != windows.ERROR_PIPE_CONNECTED {
			windows.CloseHandle(h)
			time.Sleep(200 * time.Millisecond)
			continue
		}
		f := os.NewFile(uintptr(h), name)
		handle(f)
		f.Close()
	}
}

func (p *agentPipe) serveEvents(f *os.File) {
	bad := make(chan struct{})
	p.mu.Lock()
	p.out, p.outBad = f, bad
	p.mu.Unlock()
	p.push()
	<-bad
}

func (p *agentPipe) serveCmds(f *os.File) {
	sc := bufio.NewScanner(f)
	for sc.Scan() {
		var c agentCmd
		if json.Unmarshal(sc.Bytes(), &c) != nil || p.host == nil {
			continue
		}
		switch c.C {
		case "view_only":
			p.host.SetViewOnly(c.On)
			p.logf("本机用户在连接浮窗设为%s", map[bool]string{true: "只看不控", false: "允许控制"}[c.On])
		case "audio":
			p.host.SetSessionAudio(c.On)
		case "kick":
			p.logf("本机用户在连接浮窗点了断开")
			go p.host.Kick()
		}
		p.update(func(st *agentState) {
			st.ViewOnly = p.host.ViewOnly()
			st.Audio = p.host.SessionAudio()
		})
	}
}

// update changes the state and pushes it to the window, if one listens.
func (p *agentPipe) update(change func(*agentState)) {
	if p == nil {
		return
	}
	p.mu.Lock()
	change(&p.st)
	p.mu.Unlock()
	p.push()
}

func (p *agentPipe) push() {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.out == nil {
		return
	}
	b, _ := json.Marshal(p.st)
	if _, err := p.out.Write(append(b, '\n')); err != nil {
		close(p.outBad)
		p.out, p.outBad = nil, nil
	}
}

func (p *agentPipe) onViewer(v session.ViewerInfo, remote string, connected bool) {
	if p == nil {
		return
	}
	p.update(func(st *agentState) {
		if !connected {
			if st.Remote == remote {
				*st = agentState{}
			}
			return
		}
		*st = agentState{On: true, Remote: remote, Viewer: v}
		if p.host != nil {
			st.ViewOnly = p.host.ViewOnly()
			st.AudioOK = p.host.AudioSupported()
			st.Audio = p.host.SessionAudio()
			st.Privacy, st.PrivacyBlock = p.host.PrivacyActive()
		}
	})
}

func (p *agentPipe) onPrivacy(on, block bool) {
	p.update(func(st *agentState) { st.Privacy, st.PrivacyBlock = on, block })
}

// ---- window side ----

// agentHost is the panel's view of a session the agent hosts.
type agentHost struct {
	a  *App
	mu sync.Mutex
	w  *os.File
}

func (h *agentHost) send(c agentCmd) {
	h.mu.Lock()
	w := h.w
	h.mu.Unlock()
	if w == nil {
		return
	}
	b, _ := json.Marshal(c)
	go func() { _, _ = w.Write(append(b, '\n')) }()
}

func (h *agentHost) ViewOnly() bool         { return h.a.agentSt.ViewOnly }
func (h *agentHost) SetViewOnly(v bool)     { h.send(agentCmd{C: "view_only", On: v}) }
func (h *agentHost) AudioSupported() bool   { return h.a.agentSt.AudioOK }
func (h *agentHost) SessionAudio() bool     { return h.a.agentSt.Audio }
func (h *agentHost) SetSessionAudio(v bool) { h.send(agentCmd{C: "audio", On: v}) }
func (h *agentHost) Kick()                  { h.send(agentCmd{C: "kick"}) }
func (h *agentHost) PrivacyActive() (bool, bool) {
	return h.a.agentSt.Privacy, h.a.agentSt.PrivacyBlock
}

func openPipe(name string, access uint32) (*os.File, error) {
	n, err := windows.UTF16PtrFromString(name)
	if err != nil {
		return nil, err
	}
	h, err := windows.CreateFile(n, access, 0, nil, windows.OPEN_EXISTING, 0, 0)
	if err != nil {
		return nil, err
	}
	return os.NewFile(uintptr(h), name), nil
}

// watchAgentPipe follows the agent's connection state while the temporary
// service is on. The agent may restart (it follows the console session), so
// a broken pipe just means connect again.
func (a *App) watchAgentPipe(stop chan struct{}) {
	base := agentPipeName(os.Getpid())
	h := &agentHost{a: a}
	a.agentHost = h
	stopped := func() bool {
		select {
		case <-stop:
			return true
		default:
			return false
		}
	}
	go func() {
		for !stopped() {
			ev, err := openPipe(base+"-ev", windows.GENERIC_READ)
			if err != nil {
				time.Sleep(time.Second)
				continue
			}
			cmd, err := openPipe(base+"-cmd", windows.GENERIC_WRITE)
			if err != nil {
				ev.Close()
				time.Sleep(time.Second)
				continue
			}
			h.mu.Lock()
			h.w = cmd
			h.mu.Unlock()
			sc := bufio.NewScanner(ev)
			for sc.Scan() {
				var st agentState
				if json.Unmarshal(sc.Bytes(), &st) != nil {
					continue
				}
				a.mw.Synchronize(func() {
					if a.tempWatchStop == stop {
						a.applyAgentState(st)
					}
				})
			}
			h.mu.Lock()
			h.w = nil
			h.mu.Unlock()
			cmd.Close()
			ev.Close()
			a.mw.Synchronize(func() {
				if a.tempWatchStop == stop {
					a.applyAgentState(agentState{})
				}
			})
			time.Sleep(time.Second)
		}
	}()
}

// applyAgentState shows the agent's session like the window's own (UI
// thread): the status line, the corner panel and its switches.
func (a *App) applyAgentState(st agentState) {
	prev := a.agentSt
	a.agentSt = st
	if st.On {
		a.controlledBy = describeRemote(st.Remote)
		a.privacyOn, a.privacyBlock = st.Privacy, st.PrivacyBlock
		if !prev.On || prev.Remote != st.Remote {
			a.logf("控制端已连接（临时系统服务）：%s", describeRemote(st.Remote))
		}
	} else {
		if prev.On {
			a.logf("控制端已断开（临时系统服务）：%s", describeRemote(prev.Remote))
		}
		a.controlledBy = ""
		a.privacyOn, a.privacyBlock = false, false
	}
	a.refreshHostView()

	switch {
	case !st.On:
		if a.panel != nil && a.panel.agent {
			a.closeHostPanel()
		}
	case !prev.On || prev.Remote != st.Remote:
		a.closeHostPanel()
		if a.panelOff() {
			return
		}
		p, err := a.newHostPanel(a.agentHost, st.Viewer, st.Remote)
		if err != nil {
			a.logf("打开连接浮窗失败：%v", err)
			return
		}
		p.agent = true
		a.panel = p
	case a.panel != nil && a.panel.agent:
		a.panel.sync()
	}
}
