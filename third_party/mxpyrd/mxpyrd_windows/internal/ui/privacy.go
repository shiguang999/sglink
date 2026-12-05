//go:build windows

package ui

import (
	"strings"

	"github.com/lxn/walk"

	"mxpyrd/internal/platform"
	"mxpyrd/internal/session"
)

// Privacy screen (v1.21, 隐私屏): host side settings and the viewer's
// toolbar button. The work is done in session/privacy.go and
// platform/privacy_windows.go.

// privacyScreen returns the process's privacy screen (one per process: the
// window host and a restarted host share it).
func (a *App) privacyScreen() *platform.PrivacyScreen {
	if a.privacy == nil {
		a.privacy = platform.NewPrivacyScreen(a.logf)
		if key := a.privacyExitKey(); key != "" {
			if err := a.privacy.SetExitKey(key); err != nil {
				a.logf("[host] privacy_exit_key 无效（%v），使用默认 %s", err, platform.DefaultPrivacyExitKey)
			}
		}
	}
	return a.privacy
}

// privacyExitKey reads [host] privacy_exit_key ("" = default).
func (a *App) privacyExitKey() string {
	if a.fileCfg == nil {
		return ""
	}
	v, _ := a.fileCfg.str("host", "privacy_exit_key")
	return strings.TrimSpace(v)
}

const (
	privacyItemOn    = "开启隐私屏（对方屏幕黑屏）"
	privacyItemBlock = "开启隐私屏并屏蔽对方本机键盘鼠标"
	privacyItemOff   = "关闭隐私屏"
)

// newPrivacyButton adds the toolbar button; it stays hidden until the host
// says it has a privacy screen (v1.21 hosts) and lets this viewer use it.
func (m *sessionManager) newPrivacyButton(tab *remoteTab, toolbar *walk.Composite) {
	tab.privacyBtn, _ = walk.NewPushButton(toolbar)
	if tab.privacyBtn == nil {
		return
	}
	tab.privacyBtn.SetText("隐私屏 ▼")
	tab.privacyBtn.SetToolTipText("让对方的显示器黑屏（显示「正在被远程协助，屏幕已隐藏」），你这边照常看到对方桌面；可选同时屏蔽对方本机键盘鼠标。断开后自动恢复，对方本机用户也可按快捷键退出。需要对方 v1.21 起、Windows 10 2004 起")
	tab.privacyBtn.SetVisible(false)
	tab.privacyBtn.Clicked().Attach(func() {
		client := tab.getClient()
		if client == nil {
			return
		}
		st := client.PrivacyStatus()
		switch st.State {
		case session.PrivacyUnsupported:
			m.app.msgBox("remote", "隐私屏", "对方无法开启隐私屏："+st.Reason, walk.MsgBoxIconInformation)
			return
		case session.PrivacyDenied:
			m.app.msgBox("remote", "隐私屏", "对方不允许开启隐私屏（或当前是只看不控）。", walk.MsgBoxIconInformation)
			return
		}
		items := []string{privacyItemOn}
		if st.CanBlock {
			items = append(items, privacyItemBlock)
		}
		items = append(items, privacyItemOff)
		checked := len(items) - 1
		if st.State == session.PrivacyOn {
			checked = 0
			if st.Blocking {
				checked = 1
			}
		}
		idx := m.showMenu(tab.privacyBtn, items, checked)
		if idx < 0 || idx == checked {
			return
		}
		switch items[idx] {
		case privacyItemOn:
			go client.SetPrivacy(true, false)
			m.app.logf("已请求对方开启隐私屏")
		case privacyItemBlock:
			go client.SetPrivacy(true, true)
			m.app.logf("已请求对方开启隐私屏并屏蔽对方本机键盘鼠标")
		case privacyItemOff:
			go client.SetPrivacy(false, false)
			m.app.logf("已请求对方关闭隐私屏")
		}
	})
}

// updatePrivacy shows / hides and labels the button from the host's latest
// state; it returns the status-line word ("" when off).
func (t *remoteTab) updatePrivacy(st session.PrivacyStatus) (line, tip string) {
	if t.privacyBtn == nil {
		return "", ""
	}
	show := st.Answered && st.State != session.PrivacyDenied
	if t.privacyBtn.Visible() != show {
		t.privacyBtn.SetVisible(show)
	}
	if !show {
		return "", ""
	}
	text := "隐私屏：关 ▼"
	switch st.State {
	case session.PrivacyOn:
		text = "隐私屏：开 ▼"
		line, tip = "对方已黑屏", "隐私屏：对方显示器已黑屏"
		if st.Blocking {
			tip += "，对方本机键盘鼠标已屏蔽"
		}
	case session.PrivacyUnsupported:
		text = "隐私屏：不可用"
		tip = "隐私屏：" + st.Reason
	}
	if t.privacyBtn.Text() != text {
		t.privacyBtn.SetText(text)
	}
	return line, tip
}
