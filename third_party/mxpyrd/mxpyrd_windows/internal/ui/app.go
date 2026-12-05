//go:build windows

// Package ui implements the walk based desktop interface of the tool.
package ui

import (
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/lxn/walk"
	"github.com/lxn/win"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/platform"
	"mxpyrd/internal/platform/sound"
	"mxpyrd/internal/service"
	"mxpyrd/internal/session"
	"mxpyrd/internal/transport"
)

var (
	colorIdle = walk.RGB(100, 100, 100)
	colorOK   = walk.RGB(0, 130, 0)
	colorErr  = walk.RGB(190, 30, 30)
)

// Options carries the command line configuration into the UI.
type Options struct {
	Version    string
	AutoHost   bool
	Port       string
	Password   string
	PeerIP     string
	ConfigPath string
	Capture    string // 抓屏后端：auto / gdi / dxgi
	Codec      string // 视频编码：auto / h264 / h265 / av1 / jpeg（覆盖配置文件两端设置）

	// Public network: lan / auto / p2p / relay plus the pairing details.
	Network string
	Server  string
	Room    string
	Token   string
	STUN    string

	// PrevCrashes lists crash logs left by earlier runs that ended abnormally.
	PrevCrashes []string

	// Agent of the temporary system service (v1.20): settings come from
	// standard input, and the agent exits when any of WatchPIDs exits.
	SettingsStdin bool
	WatchPIDs     []uint32
}

// App owns the main window and the session lifecycle.
//
// Since v1.15 the main window only shows what a person needs to connect,
// like the common remote desktop tools: this computer's ID and password on
// the left, the peer's ID (or LAN IP) and password on the right. Everything
// else (server, pairing token, port, capture, codec, service) lives in the
// settings dialog, and the log in its own window.
type App struct {
	mw      *walk.MainWindow
	version string

	// Host card.
	idCaption   *walk.Label
	idText      *walk.Label
	pwdText     *walk.Label
	pwdEyeBtn   *walk.PushButton
	pwdShown    bool
	pwdTextW    int // fixed width of pwdText in pixels
	newPwdBtn   *walk.PushButton
	copyBtn     *walk.PushButton
	lanInfo     *walk.Label
	hostBtn     *walk.PushButton
	hostStatus  statusLabel
	copyGen     int
	fileWins    map[*fileWindow]bool // open file transfer windows
	fileSeq     int                  // ids of file windows (Wails pages)
	approve     *approveUI           // waiting connect prompt (Wails page)
	peerPasting bool
	peerLastLen int

	// Viewer card.
	peerEdit     *walk.LineEdit
	peerPwdEdit  *walk.LineEdit
	peerEyeBtn   *walk.PushButton
	connectBtn   *walk.PushButton
	fileBtn      *walk.PushButton
	rememberPwd  *walk.CheckBox
	clientStatus statusLabel

	// Recent connections (recent.go, recentui.go).
	recents          *recentStore
	recentTV         *walk.TableView
	recentModel      *recentModel
	recentRefreshing bool
	recentTickStop   chan struct{}

	// Host connection prompt and corner panel (hostpanel.go).
	requireAccept bool
	panel         *hostPanel
	// The temporary service agent's session, from its pipe (agentpipe.go).
	agentSt   agentState
	agentHost *agentHost

	// Privacy screen (v1.21): [host] allow_privacy, the platform part
	// (one per process) and whether a viewer has it on right now.
	allowPrivacy bool
	lockOnDisc   bool // [host] lock_on_disconnect (v1.21)
	privacy      *platform.PrivacyScreen
	privacyOn    bool
	privacyBlock bool
	// tempNote explains, without a dialog, why the automatic temporary
	// system service did not start this time (UAC declined, accept
	// prompt on, failure); "" when it did or was not asked for.
	tempNote string

	// Settings state (edited in the settings dialog).
	net          networkSettings
	hostPort     string
	hostPwd      string
	allowControl bool
	allowClip    bool
	clientClip   bool
	// Remote sound (v1.19): [host] allow_audio / mute_local, [client] audio.
	allowAudio  bool
	muteLocal   bool
	clientAudio bool
	trueColor   bool   // [client] true_color
	recAuto     bool   // [client] record_auto
	recAudio    bool   // [client] record_audio
	recDir      string // [client] record_dir
	hwDecode    bool   // [client] hw_decode (v1.27, default off)
	gpuEncode   bool   // [host] gpu_encode (v1.28, default off)
	peerPort    string // default port for a LAN peer typed without one

	// svcStatus is the service line of the open settings dialog, nil when
	// the dialog is closed.
	svcStatus *walk.Label

	// v2.0 Wails front end (bridge.go): settingsSink takes the settings
	// dialog instead of running it; setSess is the hidden dialog the Wails
	// settings window edits.
	settingsSink func(*walk.Dialog, *settingsForm, []string, []*walk.Composite)
	setSess      *settingsSession

	sessions  *sessionManager
	notices   map[string]UINotice // v2.0: messages for the Wails pages
	closing   atomic.Bool
	clipboard *platform.Clipboard

	theme       themeOptions
	bodyFont    *walk.Font
	titleFont   *walk.Font
	smallFont   *walk.Font
	bigFont     *walk.Font
	windowBrush *walk.SolidColorBrush
	accentBrush *walk.SolidColorBrush
	panelBrush  *walk.SolidColorBrush
	headerTitle *walk.Label
	headerSub   *walk.Label

	// Log: always written to the file; the window is opened on demand and
	// filled from the in-memory tail.
	logMu    sync.Mutex
	logF     *os.File
	logPath  string
	logLines []string
	logSeq   int // lines logged so far (the Wails log window reads from it)
	logWin   *walk.MainWindow
	logBox   *walk.TextEdit

	// Host state.
	host         *session.Host
	capturer     *platform.Capturer
	hostRunning  bool
	hostMerged   *hostnet.Merged
	hostStop     chan struct{}
	lanOK        bool
	publicState  int // publicOff / publicConnecting / publicOnline / publicFailed
	publicErr    string
	controlledBy string

	// Temporary system service (v1.20, tempsvc.go): tempActive while ours
	// hosts this computer, tempBusy while it is being started.
	tempActive    bool
	tempBusy      bool
	tempWatchStop chan struct{}

	cfg      config
	fileCfg  *iniFile
	capture  string
	codec    string // command line -codec, overrides the ini file
	autoPwd  bool
	fixedPwd bool
}

const (
	publicOff = iota
	publicConnecting
	publicOnline
	publicFailed
)

type config struct {
	LastIP             string `json:"last_ip"`
	LastPort           string `json:"last_port"`
	HostPort           string `json:"host_port"`
	AllowControl       bool   `json:"allow_control"`
	HostClipboardOff   bool   `json:"host_clipboard_off"`
	ClientClipboardOff bool   `json:"client_clipboard_off"`
}

// New creates the main window and all widgets.
func New(opts Options) (*App, error) {
	mw, err := walk.NewMainWindow()
	if err != nil {
		return nil, err
	}

	a := &App{mw: mw, version: opts.Version, clipboard: platform.NewClipboard()}
	if !hostOnly {
		a.recents = loadRecent(recentPath())
	}
	a.theme = activeTheme
	a.initTheme()
	a.cfg = loadConfig()
	a.fileCfg = loadAppINI(opts.ConfigPath)
	if err := a.build(); err != nil {
		mw.Dispose()
		return nil, err
	}
	a.sessions = newSessionManager(a)

	a.openLogFile()
	session.StackDump = func(reason string, stacks []byte) {
		dir, err := logDir()
		if err != nil {
			return
		}
		name := filepath.Join(dir, fmt.Sprintf("mxpy_rd_stacks_%s_%d.txt", time.Now().Format("20060102_150405"), os.Getpid()))
		if os.WriteFile(name, append([]byte(reason+"\r\n\r\n"), stacks...), 0o644) == nil {
			a.logf("%s，已记录诊断信息：%s", reason, name)
		}
	}
	a.applyConfig(opts)

	mw.Closing().Attach(func(canceled *bool, reason walk.CloseReason) {
		a.shutdown()
	})

	a.logf("墨雪飘影远程 v%s 已启动", a.version)
	a.logf("本机地址：%s", localIPs())
	if a.logPath != "" {
		a.logf("日志文件：%s", a.logPath)
	}
	for _, p := range opts.PrevCrashes {
		a.logf("检测到上次异常退出，崩溃日志：%s", p)
	}
	if a.fileCfg != nil && a.fileCfg.path != "" {
		a.logf("配置文件：%s", a.fileCfg.path)
	}
	if a.fixedPwd {
		a.logf("密码策略：使用配置文件/命令行指定的固定密码")
		if len(a.hostPwd) < 6 {
			a.logf("警告：固定密码少于 6 位，被控端无法启动")
		}
	} else {
		a.logf("密码策略：每次启动随机生成")
	}

	if !Headless {
		centerOnScreen(a.mw)
		a.mw.Show()
	}

	svcState := service.Query()
	if !svcState.Installed {
		a.cleanupTempService()
	}
	if svcState.Running {
		a.logf("系统服务正在运行：本机已由服务作为被控端（锁屏/UAC 可用），界面里不再启动被控端")
	}

	// Like other remote desktop tools the host is ready as soon as the
	// program runs; [host] auto_start = false turns that off.
	autoStart := true
	if v, ok := a.fileCfg.boolean("host", "auto_start"); ok {
		autoStart = v
	}
	if opts.AutoHost {
		autoStart = true
	}
	switch {
	case svcState.Running:
		a.refreshHostView()
	case autoStart:
		a.startHost()
	default:
		a.refreshHostView()
	}
	// [host] temp_service (default true since v1.21): ask for the temporary
	// system service right away (one UAC prompt). Never with the permanent
	// service installed, and not while every connection needs the local
	// user's accept (the service has no window for the prompt).
	// Only when this window is meant to be connectable at start
	// ([host] auto_start, default true).
	if !svcState.Installed && autoStart && a.wantsTempService() {
		switch {
		case a.requireAccept:
			a.tempNote = "已开启「每次连接需本机点击接受」，本次未开启临时系统服务（锁屏 / UAC 界面无法远程查看）"
			a.logf("%s", a.tempNote)
			a.refreshHostView()
		case svcState.Running || service.QueryTemp().Running:
		default:
			a.logf("每次启动自动开启临时系统服务（[host] temp_service = true）")
			a.startTempService(false)
		}
	}
	a.startRecentTimer()

	return a, nil
}

// Run enters the Windows message loop.
func (a *App) Run() int {
	return a.mw.Run()
}

func (a *App) initTheme() {
	family := a.theme.fontFamily
	if family == "" {
		family = "Microsoft YaHei"
	}
	if f, err := walk.NewFont(family, 18, walk.FontBold); err == nil {
		a.bigFont = f
	} else if f, err := walk.NewFont("Tahoma", 18, walk.FontBold); err == nil {
		a.bigFont = f
	}
	if !a.theme.modern {
		return
	}
	a.smallFont = a.theme.newFont(a.theme.bodyPt-1, false)
	a.bodyFont = a.theme.newFont(a.theme.bodyPt, false)
	a.titleFont = a.theme.newFont(a.theme.titlePt, true)
	if brush, err := walk.NewSolidColorBrush(a.theme.windowBG); err == nil {
		a.windowBrush = brush
	}
	if brush, err := walk.NewSolidColorBrush(a.theme.accent); err == nil {
		a.accentBrush = brush
	}
	if brush, err := walk.NewSolidColorBrush(a.theme.panelBG); err == nil {
		a.panelBrush = brush
	}
}

// newStatus creates the status widget for the active skin: a plain label in
// the classic build, a colored badge in the modern build.
func (a *App) newStatus(parent walk.Container, text string, color walk.Color) (statusLabel, error) {
	if a.theme.modern {
		return newStatusBadge(parent, text, color, a.bodyFont)
	}
	label, err := walk.NewLabel(parent)
	if err != nil {
		return nil, err
	}
	_ = label.SetEllipsisMode(walk.EllipsisEnd)
	label.SetText(text)
	label.SetTextColor(color)
	return label, nil
}

func (a *App) build() error {
	mw := a.mw
	title := "墨雪飘影远程"
	if hostOnly {
		title = "远程协助（仅被控端）"
	}
	if platform.SelfElevated() {
		title += "（管理员）"
	}
	_ = mw.SetTitle(title + " v" + a.version)
	if hostOnly {
		_ = mw.SetSize(walk.Size{Width: 440, Height: 470})
	} else {
		_ = mw.SetSize(walk.Size{Width: 780, Height: 470 + recentListHeight + 10})
	}
	if icon, err := walk.NewIconFromResourceId(2); err == nil {
		_ = mw.SetIcon(icon)
	}
	mw.ToolBar().SetVisible(false)
	mw.StatusBar().SetVisible(false)

	if a.theme.modern {
		if a.windowBrush != nil {
			mw.SetBackground(a.windowBrush)
		}
		if a.bodyFont != nil {
			mw.SetFont(a.bodyFont)
		}
	}

	rootLayout := walk.NewVBoxLayout()
	_ = rootLayout.SetMargins(walk.Margins{
		HNear: a.theme.margin, VNear: a.theme.margin,
		HFar: a.theme.margin, VFar: a.theme.margin,
	})
	_ = rootLayout.SetSpacing(a.theme.spacing)
	if err := mw.SetLayout(rootLayout); err != nil {
		return err
	}

	if a.theme.header {
		if err := a.buildHeader(mw); err != nil {
			return err
		}
	}

	cards, err := walk.NewComposite(mw)
	if err != nil {
		return err
	}
	if a.theme.modern && a.windowBrush != nil {
		cards.SetBackground(a.windowBrush)
	}
	cardsLayout := walk.NewHBoxLayout()
	_ = cardsLayout.SetMargins(walk.Margins{})
	_ = cardsLayout.SetSpacing(a.theme.spacing)
	if err := cards.SetLayout(cardsLayout); err != nil {
		return err
	}
	hostCard, err := a.buildHostCard(cards)
	if err != nil {
		return err
	}
	_ = cardsLayout.SetStretchFactor(hostCard, 1)
	if !hostOnly {
		clientCard, err := a.buildClientCard(cards)
		if err != nil {
			return err
		}
		_ = cardsLayout.SetStretchFactor(clientCard, 1)
	}
	_ = rootLayout.SetStretchFactor(cards, 1)

	if !hostOnly {
		if _, err := a.buildRecentCard(mw); err != nil {
			return err
		}
	}

	if err := a.buildFooter(mw); err != nil {
		return err
	}

	if a.theme.modern {
		a.applyModernFonts()
	} else {
		a.applyBigFonts()
	}
	return nil
}

func (a *App) applyBigFonts() {
	for _, l := range []*walk.Label{a.idText, a.pwdText} {
		if l != nil && a.bigFont != nil {
			l.SetFont(a.bigFont)
		}
	}
	for _, l := range []*walk.Label{a.idCaption, a.lanInfo} {
		if l != nil && a.smallFont != nil {
			l.SetFont(a.smallFont)
		}
	}
}

// newCard is a group box holding one side of the window.
func (a *App) newCard(parent walk.Container, title string) (*walk.GroupBox, *walk.GridLayout, error) {
	gb, err := walk.NewGroupBox(parent)
	if err != nil {
		return nil, nil, err
	}
	_ = gb.SetTitle(title)
	grid := walk.NewGridLayout()
	_ = grid.SetMargins(walk.Margins{HNear: 14, VNear: 10, HFar: 14, VFar: 12})
	_ = grid.SetSpacing(6)
	if err := gb.SetLayout(grid); err != nil {
		return nil, nil, err
	}
	_ = grid.SetColumnStretchFactor(0, 1)
	return gb, grid, nil
}

func (a *App) mutedLabel(parent walk.Container, text string) *walk.Label {
	l, _ := walk.NewLabel(parent)
	l.SetText(text)
	l.SetTextColor(colorIdle)
	return l
}

func (a *App) buildHostCard(parent walk.Container) (*walk.GroupBox, error) {
	gb, grid, err := a.newCard(parent, "允许控制本机")
	if err != nil {
		return nil, err
	}

	a.idCaption = a.mutedLabel(gb, "本机 ID")
	a.idText, _ = walk.NewLabel(gb)
	a.idText.SetText("—")
	a.copyBtn, _ = walk.NewPushButton(gb)
	a.copyBtn.SetText("复制")
	a.copyBtn.SetToolTipText("把本机 ID 和密码复制到剪贴板，方便发给对方")
	_ = a.copyBtn.SetMinMaxSize(walk.Size{Width: 72}, walk.Size{Width: 90})

	pwdCaption := a.mutedLabel(gb, "密码")
	// Password hidden by default with a 显示 / 隐藏 toggle beside it
	// (v1.29.1, user asked for the eye button).
	pwdRow, _ := walk.NewComposite(gb)
	pwdRowLayout := walk.NewHBoxLayout()
	_ = pwdRowLayout.SetMargins(walk.Margins{})
	_ = pwdRowLayout.SetSpacing(6)
	_ = pwdRowLayout.SetAlignment(walk.AlignHNearVCenter)
	_ = pwdRow.SetLayout(pwdRowLayout)
	a.pwdText, _ = walk.NewLabel(pwdRow)
	a.pwdText.SetText("—")
	// 显示 / 隐藏 sits in the button column under 复制 (same width, so
	// the two line up); 换一个 stays on the password row.
	a.pwdEyeBtn, _ = walk.NewPushButton(gb)
	a.pwdEyeBtn.SetText("显示")
	a.pwdEyeBtn.SetToolTipText("显示 / 隐藏密码")
	_ = a.pwdEyeBtn.SetMinMaxSize(walk.Size{Width: 72}, walk.Size{Width: 90})
	hsp, _ := walk.NewHSpacer(pwdRow)
	_ = pwdRowLayout.SetStretchFactor(hsp, 1)
	a.newPwdBtn, _ = walk.NewPushButton(pwdRow)
	a.newPwdBtn.SetText("换一个")
	a.newPwdBtn.SetToolTipText("重新生成随机密码；已连接的对方不受影响，新连接要用新密码")
	_ = a.newPwdBtn.SetMinMaxSize(walk.Size{Width: 72}, walk.Size{Width: 90})

	a.lanInfo = a.mutedLabel(gb, "")

	vsp, _ := walk.NewVSpacer(gb)

	// Status and 启动/停止 share one row with the same height so the badge
	// lines up with the button (v1.17.3; in two grid cells it sat higher).
	hostRow, _ := walk.NewComposite(gb)
	hostRowLayout := walk.NewHBoxLayout()
	_ = hostRowLayout.SetMargins(walk.Margins{})
	_ = hostRowLayout.SetSpacing(8)
	_ = hostRowLayout.SetAlignment(walk.AlignHNearVCenter)
	_ = hostRow.SetLayout(hostRowLayout)
	a.hostStatus, _ = a.newStatus(hostRow, "未启动", colorIdle)
	a.hostBtn, _ = walk.NewPushButton(hostRow)
	a.hostBtn.SetText("停止")
	_ = a.hostBtn.SetMinMaxSize(walk.Size{Width: 72}, walk.Size{Width: 90})
	// The button keeps its own height (Windows never draws it smaller, so a
	// fixed row height cut off its top and bottom edges, v1.17.3) and the
	// badge takes the same height so the two line up (v1.17.4).
	if h := a.hostBtn.SizeHint().Height; h >= 20 {
		_ = hostRow.SetMinMaxSizePixels(walk.Size{Height: h}, walk.Size{Height: h})
		if b, ok := a.hostStatus.(*statusBadge); ok {
			b.setHeightPixels(h)
		}
	}
	_ = hostRowLayout.SetStretchFactor(a.hostStatus, 1)

	_ = grid.SetRange(a.idCaption, walk.Rectangle{X: 0, Y: 0, Width: 2, Height: 1})
	_ = grid.SetRange(a.idText, walk.Rectangle{X: 0, Y: 1, Width: 1, Height: 1})
	_ = grid.SetRange(a.copyBtn, walk.Rectangle{X: 1, Y: 1, Width: 1, Height: 1})
	_ = grid.SetRange(pwdCaption, walk.Rectangle{X: 0, Y: 2, Width: 2, Height: 1})
	_ = grid.SetRange(pwdRow, walk.Rectangle{X: 0, Y: 3, Width: 1, Height: 1})
	_ = grid.SetRange(a.pwdEyeBtn, walk.Rectangle{X: 1, Y: 3, Width: 1, Height: 1})
	_ = grid.SetRange(a.lanInfo, walk.Rectangle{X: 0, Y: 4, Width: 2, Height: 1})
	_ = grid.SetRange(vsp, walk.Rectangle{X: 0, Y: 5, Width: 2, Height: 1})
	_ = grid.SetRange(hostRow, walk.Rectangle{X: 0, Y: 6, Width: 2, Height: 1})

	a.copyBtn.Clicked().Attach(a.copyConnectionInfo)
	a.pwdEyeBtn.Clicked().Attach(func() {
		a.pwdShown = !a.pwdShown
		a.refreshHostView()
	})
	a.newPwdBtn.Clicked().Attach(func() {
		if a.fixedPwd || a.tempActive {
			return
		}
		a.setHostPassword(randomPassword(10))
		a.logf("已更换访问密码")
	})
	a.hostBtn.Clicked().Attach(a.toggleHost)
	return gb, nil
}

func (a *App) buildClientCard(parent walk.Container) (*walk.GroupBox, error) {
	gb, grid, err := a.newCard(parent, "控制远程电脑")
	if err != nil {
		return nil, err
	}

	peerCaption := a.mutedLabel(gb, "对方 ID 或 IP")
	a.peerEdit, _ = walk.NewLineEdit(gb)
	a.peerEdit.SetCueBanner("对方 ID，或局域网 IP，如 192.168.1.100")
	a.peerEdit.SetMaxLength(80)

	pwdCaption := a.mutedLabel(gb, "密码")
	peerPwdRow, _ := walk.NewComposite(gb)
	peerPwdLayout := walk.NewHBoxLayout()
	_ = peerPwdLayout.SetMargins(walk.Margins{})
	_ = peerPwdLayout.SetSpacing(6)
	_ = peerPwdRow.SetLayout(peerPwdLayout)
	a.peerPwdEdit, _ = walk.NewLineEdit(peerPwdRow)
	a.peerPwdEdit.SetPasswordMode(true)
	a.peerPwdEdit.SetMaxLength(64)
	a.peerPwdEdit.SetCueBanner("对方显示的密码")
	a.peerEyeBtn, _ = walk.NewPushButton(peerPwdRow)
	a.peerEyeBtn.SetText("显示")
	a.peerEyeBtn.SetToolTipText("显示 / 隐藏输入的密码")
	_ = a.peerEyeBtn.SetMinMaxSize(walk.Size{Width: 52}, walk.Size{Width: 64})
	_ = peerPwdLayout.SetStretchFactor(a.peerPwdEdit, 1)
	a.peerEyeBtn.Clicked().Attach(func() {
		hidden := a.peerEyeBtn.Text() == "显示"
		a.peerPwdEdit.SetPasswordMode(!hidden)
		// EM_SETPASSWORDCHAR does not repaint the edit by itself.
		win.InvalidateRect(a.peerPwdEdit.Handle(), nil, true)
		win.UpdateWindow(a.peerPwdEdit.Handle())
		if hidden {
			a.peerEyeBtn.SetText("隐藏")
		} else {
			a.peerEyeBtn.SetText("显示")
		}
	})

	// 连接 (remote desktop) and 文件传输 (file-transfer-only session) side
	// by side.
	btnRow, _ := walk.NewComposite(gb)
	btnLayout := walk.NewHBoxLayout()
	_ = btnLayout.SetMargins(walk.Margins{})
	_ = btnLayout.SetSpacing(8)
	_ = btnRow.SetLayout(btnLayout)
	a.connectBtn, _ = walk.NewPushButton(btnRow)
	a.connectBtn.SetText("连接")
	_ = a.connectBtn.SetMinMaxSize(walk.Size{Height: 34}, walk.Size{Height: 40})
	a.fileBtn, _ = walk.NewPushButton(btnRow)
	a.fileBtn.SetText("文件传输")
	a.fileBtn.SetToolTipText("只传文件：用同样的 ID / IP 和密码连接，对方不传画面、不接受键鼠")
	_ = a.fileBtn.SetMinMaxSize(walk.Size{Width: 110, Height: 34}, walk.Size{Width: 140, Height: 40})
	_ = btnLayout.SetStretchFactor(a.connectBtn, 2)
	_ = btnLayout.SetStretchFactor(a.fileBtn, 1)

	a.rememberPwd, _ = walk.NewCheckBox(gb)
	a.rememberPwd.SetText("记住密码（本机加密保存，只有当前 Windows 用户能解开）")

	hint := a.mutedLabel(gb, "输入数字 ID 走公网（P2P 优先，不通自动中转）；输入 IP 走局域网直连。")
	vsp, _ := walk.NewVSpacer(gb)
	a.clientStatus, _ = a.newStatus(gb, "未连接", colorIdle)

	_ = grid.SetRange(peerCaption, walk.Rectangle{X: 0, Y: 0, Width: 1, Height: 1})
	_ = grid.SetRange(a.peerEdit, walk.Rectangle{X: 0, Y: 1, Width: 1, Height: 1})
	_ = grid.SetRange(pwdCaption, walk.Rectangle{X: 0, Y: 2, Width: 1, Height: 1})
	_ = grid.SetRange(peerPwdRow, walk.Rectangle{X: 0, Y: 3, Width: 1, Height: 1})
	_ = grid.SetRange(a.rememberPwd, walk.Rectangle{X: 0, Y: 4, Width: 1, Height: 1})
	_ = grid.SetRange(btnRow, walk.Rectangle{X: 0, Y: 5, Width: 1, Height: 1})
	_ = grid.SetRange(hint, walk.Rectangle{X: 0, Y: 6, Width: 1, Height: 1})
	_ = grid.SetRange(vsp, walk.Rectangle{X: 0, Y: 7, Width: 1, Height: 1})
	_ = grid.SetRange(a.clientStatus, walk.Rectangle{X: 0, Y: 8, Width: 1, Height: 1})

	a.connectBtn.Clicked().Attach(a.connectRemote)
	a.fileBtn.Clicked().Attach(a.connectFiles)
	a.peerEdit.TextChanged().Attach(a.onPeerTextChanged)
	for _, e := range []*walk.LineEdit{a.peerEdit, a.peerPwdEdit} {
		e.KeyDown().Attach(func(key walk.Key) {
			if key == walk.KeyReturn {
				a.connectRemote()
			}
		})
	}
	return gb, nil
}

func (a *App) buildFooter(parent walk.Container) error {
	bar, err := walk.NewComposite(parent)
	if err != nil {
		return err
	}
	if a.theme.modern && a.windowBrush != nil {
		bar.SetBackground(a.windowBrush)
	}
	layout := walk.NewHBoxLayout()
	_ = layout.SetMargins(walk.Margins{})
	_ = layout.SetSpacing(8)
	if err := bar.SetLayout(layout); err != nil {
		return err
	}
	settingsBtn, _ := walk.NewPushButton(bar)
	settingsBtn.SetText("设置…")
	settingsBtn.SetToolTipText("连接方式、服务器、配对凭据、端口、固定密码、抓屏、画质、系统服务")
	settingsBtn.Clicked().Attach(a.openSettings)
	logBtn, _ := walk.NewPushButton(bar)
	logBtn.SetText("日志…")
	logBtn.Clicked().Attach(a.openLogWindow)
	aboutBtn, _ := walk.NewPushButton(bar)
	aboutBtn.SetText("关于")
	aboutBtn.Clicked().Attach(a.openAbout)
	_, _ = walk.NewHSpacer(bar)
	ver := a.mutedLabel(bar, "v"+a.version+" · AES-256-GCM")
	_ = ver
	return nil
}

// buildHeader adds the colored title banner used by the modern skin.
func (a *App) buildHeader(parent walk.Container) error {
	header, err := walk.NewComposite(parent)
	if err != nil {
		return err
	}
	if a.accentBrush != nil {
		header.SetBackground(a.accentBrush)
	}
	headerLayout := walk.NewHBoxLayout()
	_ = headerLayout.SetMargins(walk.Margins{HNear: 18, VNear: 12, HFar: 18, VFar: 12})
	_ = headerLayout.SetSpacing(0)
	if err := header.SetLayout(headerLayout); err != nil {
		return err
	}

	texts, err := walk.NewComposite(header)
	if err != nil {
		return err
	}
	textLayout := walk.NewVBoxLayout()
	_ = textLayout.SetMargins(walk.Margins{})
	_ = textLayout.SetSpacing(2)
	if err := texts.SetLayout(textLayout); err != nil {
		return err
	}

	a.headerTitle, _ = walk.NewLabel(texts)
	a.headerTitle.SetText("墨雪飘影远程")
	a.headerTitle.SetTextColor(a.theme.accentText)
	if a.titleFont != nil {
		a.headerTitle.SetFont(a.titleFont)
	}

	a.headerSub, _ = walk.NewLabel(texts)
	subtitle := "局域网 + 公网 · AES-256-GCM 加密 · 支持 Windows 10 / 11"
	if hostOnly {
		subtitle = "仅被控端 · AES-256-GCM 加密 · 支持 Windows 10 / 11"
	}
	a.headerSub.SetText(subtitle)
	a.headerSub.SetTextColor(walk.RGB(191, 219, 254))
	if a.smallFont != nil {
		a.headerSub.SetFont(a.smallFont)
	}

	// The spacer makes the header report itself as horizontally growable, so
	// the accent band spans the full window width instead of shrinking to the
	// text size.
	if _, err := walk.NewHSpacer(header); err != nil {
		return err
	}

	return nil
}

// applyModernFonts walks the widget tree and applies the theme font. Fonts set
// on new controls after the window font was assigned are not always inherited,
// so make it explicit.
func (a *App) applyModernFonts() {
	if a.bodyFont == nil {
		return
	}
	var visit func(w walk.Widget)
	visit = func(w walk.Widget) {
		switch c := w.(type) {
		case *walk.PushButton:
			c.SetFont(a.bodyFont)
		case *walk.CheckBox:
			c.SetFont(a.bodyFont)
		case *walk.RadioButton:
			c.SetFont(a.bodyFont)
		case *walk.LineEdit:
			c.SetFont(a.bodyFont)
		case *walk.Label:
			c.SetFont(a.bodyFont)
		case *walk.GroupBox:
			c.SetFont(a.bodyFont)
		}
		if container, ok := w.(walk.Container); ok {
			for i := 0; i < container.Children().Len(); i++ {
				visit(container.Children().At(i))
			}
		}
	}
	for i := 0; i < a.mw.Children().Len(); i++ {
		visit(a.mw.Children().At(i))
	}
	if a.headerTitle != nil && a.titleFont != nil {
		a.headerTitle.SetFont(a.titleFont)
	}
	if a.headerSub != nil && a.smallFont != nil {
		a.headerSub.SetFont(a.smallFont)
	}
	a.applyBigFonts()
}

// captureLabel is the text shown on the capture-mode button.
func (a *App) captureLabel() string {
	switch a.captureBackend() {
	case platform.BackendGDI:
		return "GDI（兼容）"
	case platform.BackendDXGI:
		return "DXGI（GPU）"
	}
	return "自动（推荐）"
}

// captureBackend resolves the capture backend: the command line wins, then the
// INI file, then the built-in auto default. This is what makes it possible to
// A/B test DXGI against GDI on the same machine.
func (a *App) captureBackend() platform.CaptureBackend {
	name := strings.ToLower(strings.TrimSpace(a.capture))
	if name == "" && a.fileCfg != nil {
		if v, ok := a.fileCfg.str("host", "capture"); ok {
			name = strings.ToLower(strings.TrimSpace(v))
		}
	}
	return parseCaptureBackend(name)
}

func parseCaptureBackend(name string) platform.CaptureBackend {
	switch strings.ToLower(strings.TrimSpace(name)) {
	case "gdi", "bitblt":
		return platform.BackendGDI
	case "dxgi", "dup", "duplication":
		return platform.BackendDXGI
	default:
		return platform.BackendAuto
	}
}

// codecPref resolves the video codec option for one side ("host" or
// "client"): the command line wins, then the ini file, then auto.
func (a *App) codecPref(section string) string {
	if v := strings.TrimSpace(a.codec); v != "" {
		return v
	}
	if a.fileCfg != nil {
		if v, ok := a.fileCfg.str(section, "codec"); ok && strings.TrimSpace(v) != "" {
			return strings.TrimSpace(v)
		}
	}
	return "auto"
}

// udpEnabled reads the udp option for one side ("host" or "client");
// default on.
func (a *App) udpEnabled(section string) bool {
	if a.fileCfg != nil {
		if v, ok := a.fileCfg.boolean(section, "udp"); ok {
			return v
		}
	}
	return true
}

func (a *App) applyConfig(opts Options) {
	a.capture = opts.Capture
	a.codec = opts.Codec

	a.allowControl = a.cfg.AllowControl
	if v, ok := a.fileCfg.boolean("host", "allow_control"); ok {
		a.allowControl = v
	}
	a.allowClip = !a.cfg.HostClipboardOff
	if v, ok := a.fileCfg.boolean("host", "allow_clipboard"); ok {
		a.allowClip = v
	}
	a.requireAccept = false
	if v, ok := a.fileCfg.boolean("host", "require_accept"); ok {
		a.requireAccept = v
	}
	a.allowPrivacy = true
	if v, ok := a.fileCfg.boolean("host", "allow_privacy"); ok {
		a.allowPrivacy = v
	}
	a.lockOnDisc = false
	if v, ok := a.fileCfg.boolean("host", "lock_on_disconnect"); ok {
		a.lockOnDisc = v
	}
	a.clientClip = !a.cfg.ClientClipboardOff
	if v, ok := a.fileCfg.boolean("client", "clipboard"); ok {
		a.clientClip = v
	}
	a.allowAudio, a.muteLocal, a.clientAudio = true, false, true
	if v, ok := a.fileCfg.boolean("host", "allow_audio"); ok {
		a.allowAudio = v
	}
	if v, ok := a.fileCfg.boolean("host", "mute_local"); ok {
		a.muteLocal = v
	}
	if v, ok := a.fileCfg.boolean("client", "audio"); ok {
		a.clientAudio = v
	}
	a.trueColor = false
	if v, ok := a.fileCfg.boolean("client", "true_color"); ok {
		a.trueColor = v
	}
	a.recAuto, a.recAudio = false, true
	if v, ok := a.fileCfg.boolean("client", "record_auto"); ok {
		a.recAuto = v
	}
	if v, ok := a.fileCfg.boolean("client", "record_audio"); ok {
		a.recAudio = v
	}
	a.recDir, _ = a.fileCfg.str("client", "record_dir")
	a.recDir = strings.TrimSpace(a.recDir)
	a.hwDecode = false
	if v, ok := a.fileCfg.boolean("client", "hw_decode"); ok {
		a.hwDecode = v
	}
	platform.SetHardwareDecode(a.hwDecode)
	a.gpuEncode = false
	if v, ok := a.fileCfg.boolean("host", "gpu_encode"); ok {
		a.gpuEncode = v
	}
	platform.SetGPUEncode(a.gpuEncode)
	platform.HWDecodeLog = func(s string) { a.logf("%s", s) }

	hostPort := a.cfg.HostPort
	if v, ok := a.fileCfg.str("host", "port"); ok && strings.TrimSpace(v) != "" {
		hostPort = strings.TrimSpace(v)
	}
	if hostPort == "" {
		hostPort = "9527"
	}
	if opts.Port != "" {
		hostPort = opts.Port
	}
	a.hostPort = hostPort

	a.peerPort = a.cfg.LastPort
	if v, ok := a.fileCfg.str("client", "last_port"); ok && strings.TrimSpace(v) != "" {
		a.peerPort = strings.TrimSpace(v)
	}
	if a.peerPort == "" {
		a.peerPort = "9527"
	}

	a.autoPwd = true
	if v, ok := a.fileCfg.boolean("host", "auto_password"); ok {
		a.autoPwd = v
	}
	pwd := ""
	if opts.Password != "" {
		pwd = opts.Password
		a.autoPwd = false
	} else if !a.autoPwd {
		if v, _ := a.fileCfg.str("host", "password"); strings.TrimSpace(v) != "" {
			pwd = strings.TrimSpace(v)
		}
	}
	a.fixedPwd = !a.autoPwd
	if pwd == "" {
		pwd = randomPassword(10)
		a.fixedPwd = false
	}
	a.hostPwd = pwd

	a.applyNetworkConfig(opts)

	if a.peerEdit != nil {
		last := ""
		for _, key := range [][2]string{{"client", "last_peer"}, {"network", "peer"}, {"client", "last_ip"}} {
			if v, ok := a.fileCfg.str(key[0], key[1]); ok && strings.TrimSpace(v) != "" {
				last = strings.TrimSpace(v)
				break
			}
		}
		if last == "" {
			last = a.cfg.LastIP
		}
		if opts.PeerIP != "" {
			last = opts.PeerIP
		}
		_ = a.peerEdit.SetText(last)
	}
	a.refreshHostView()
}

func (a *App) setHostPassword(pwd string) {
	a.hostPwd = pwd
	if a.host != nil {
		a.host.SetPassword(pwd)
	}
	a.refreshHostView()
}

// refreshHostView updates the ID, password and status of the host card.
func (a *App) refreshHostView() {
	if a.idText == nil {
		return
	}
	lan := firstLocalIP()
	if a.publicEnabled() {
		a.idCaption.SetText("本机 ID")
		a.idText.SetText(hostnet.FormatID(a.net.room))
		if lan != "" {
			a.lanInfo.SetText("局域网也可直接输入 IP：" + lan)
		} else {
			a.lanInfo.SetText("")
		}
	} else {
		a.idCaption.SetText("本机 IP（局域网）")
		if lan == "" {
			lan = "未检测到局域网 IP"
		}
		a.idText.SetText(lan)
		a.lanInfo.SetText("公网连接：在「设置」里填写中转服务器后显示本机 ID")
	}
	// The label keeps one width for both states (the widest of the password
	// and the mask), so 显示 / 隐藏 no longer grows or shrinks the window.
	a.fixPwdWidth(a.hostPwd, strings.Repeat("*", 8))
	if a.pwdShown || a.hostPwd == "" {
		a.pwdText.SetText(a.hostPwd)
		a.pwdEyeBtn.SetText("隐藏")
	} else {
		a.pwdText.SetText(strings.Repeat("*", 8))
		a.pwdEyeBtn.SetText("显示")
	}
	a.newPwdBtn.SetVisible(!a.fixedPwd && !a.tempActive)
	if a.fixedPwd {
		_ = a.pwdText.SetToolTipText("固定密码（在「设置」里修改）")
	} else {
		_ = a.pwdText.SetToolTipText("每次启动随机生成")
	}

	text, color, tip := a.hostStatusText()
	a.hostStatus.SetText(text)
	a.hostStatus.SetTextColor(color)
	if t, ok := a.hostStatus.(interface{ SetToolTipText(string) error }); ok {
		_ = t.SetToolTipText(tip)
	}
	if a.hostRunning || a.tempActive {
		a.hostBtn.SetText("停止")
	} else {
		a.hostBtn.SetText("启动")
	}
}

func (a *App) hostStatusText() (string, walk.Color, string) {
	if a.controlledBy != "" {
		if a.privacyOn {
			tip := "对方开启了隐私屏：本机显示器黑屏，对方仍能看到桌面"
			if a.privacyBlock {
				tip += "；本机键盘鼠标已屏蔽"
			}
			return "正在被 " + a.controlledBy + " 控制 · 隐私屏", colorErr, tip
		}
		return "正在被 " + a.controlledBy + " 控制", colorErr, ""
	}
	if !a.hostRunning {
		if a.tempBusy {
			return "正在开启临时系统服务…", colorIdle, ""
		}
		if a.tempActive {
			return "临时系统服务托管中", colorOK, "本机由临时系统服务作为被控端（ID 和密码不变），锁屏 / UAC 界面可远程查看和操作；退出程序时自动删除"
		}
		if service.Query().Running {
			return "系统服务托管中，可被连接", colorOK, "本机由系统服务作为被控端，ID 和密码以配置文件为准"
		}
		if service.QueryTemp().Running {
			return "另一个程序的临时系统服务托管中", colorOK, "另一个正在运行的远程协助程序开启了临时系统服务，本机由它作为被控端"
		}
		return "未启动，对方无法连接", colorIdle, ""
	}
	parts := []string{}
	if a.lanOK {
		parts = append(parts, "局域网")
	}
	tip := ""
	switch a.publicState {
	case publicOnline:
		parts = append(parts, "公网")
	case publicConnecting:
		tip = "正在连接中转服务器 " + a.net.server
	case publicFailed:
		tip = "公网未上线：" + a.publicErr + "（自动重试）"
	}
	if len(parts) == 0 {
		if a.publicState == publicConnecting {
			return "正在连接服务器…", colorIdle, tip
		}
		return "公网未上线，正在重试", colorErr, tip
	}
	text := "已就绪 · " + strings.Join(parts, " + ")
	color := colorOK
	if a.tempNote != "" {
		if tip != "" {
			tip += "\n"
		}
		tip += a.tempNote + "。可在「设置 → 系统服务 → 管理…」重新开启"
	}
	if a.publicState == publicConnecting {
		text += "（公网连接中…）"
	} else if a.publicState == publicFailed {
		text += "（公网未上线）"
		color = colorErr
	}
	return text, color, tip
}

// onPeerTextChanged notices a paste of the block the 复制 button makes
// ("远程协助 / ID：… / 密码：…"). A single-line edit keeps only its first
// line, so the block is read from the clipboard and both fields are filled.
func (a *App) onPeerTextChanged() {
	if a.peerPasting {
		return
	}
	text := a.peerEdit.Text()
	grew := len(text) - a.peerLastLen
	a.peerLastLen = len(text)
	if grew < 2 { // typing, not a paste
		return
	}
	clip, err := platform.NewClipboard().Text()
	if err != nil || !strings.Contains(clip, "\n") {
		return
	}
	peer, pwd, ok := hostnet.ParseShareText(clip)
	if !ok {
		return
	}
	a.peerPasting = true
	defer func() { a.peerPasting = false }()
	_ = a.peerEdit.SetText(hostnet.FormatID(peer))
	a.peerLastLen = len(a.peerEdit.Text())
	_ = a.peerPwdEdit.SetText(pwd)
	a.setClientStatus("已从剪贴板填入对方 ID 和密码", colorIdle)
}

// connectRemote reads the single peer field: an IP goes straight over the
// LAN, anything else is an ID on the public server.
func (a *App) connectRemote() {
	target, pwd, ok := a.peerTarget("")
	if !ok {
		return
	}
	a.sessions.open(target, pwd)
}

// connectFiles opens a file-transfer-only connection to the same peer, in
// its own window.
func (a *App) connectFiles() {
	target, pwd, ok := a.peerTarget("（文件传输）")
	if !ok {
		return
	}
	a.openFileWindow(target, pwd)
}

// peerTarget validates the peer field and password and works out how to
// reach the peer; on error it shows the reason and returns ok=false.
func (a *App) peerTarget(what string) (dialTarget, string, bool) {
	text := strings.TrimSpace(a.peerEdit.Text())
	pwd := a.peerPwdEdit.Text()
	peer, err := hostnet.ParsePeer(text, a.peerPort)
	if err != nil {
		a.setClientStatus(err.Error(), colorErr)
		return dialTarget{}, "", false
	}
	if pwd == "" {
		a.setClientStatus("请输入对方的密码", colorErr)
		return dialTarget{}, "", false
	}
	if a.fileCfg != nil {
		_ = a.fileCfg.set("client", "last_peer", text)
	}
	if peer.LAN {
		host, port, _ := net.SplitHostPort(peer.Addr)
		a.cfg.LastIP = host
		a.cfg.LastPort = port
		a.saveConfig()
		a.setClientStatus("正在连接 "+peer.Addr, colorIdle)
		a.logf("正在连接 %s（局域网直连）%s…", peer.Addr, what)
		return dialTarget{label: peer.Addr, peer: recentKey(text, a.peerPort), remember: a.remembering()}, pwd, true
	}
	if !a.net.mode.Public() {
		a.setClientStatus("当前是「仅局域网」模式，请输入对方 IP，或在设置里改连接方式", colorErr)
		return dialTarget{}, "", false
	}
	if a.net.server == "" {
		a.setClientStatus("还没有配置中转服务器：请在「设置」里填写，或输入对方局域网 IP", colorErr)
		return dialTarget{}, "", false
	}
	cfg, err := a.transportConfigFor(peer.ID)
	if err != nil {
		a.setClientStatus(err.Error(), colorErr)
		return dialTarget{}, "", false
	}
	a.net.peer = peer.ID
	a.saveNetwork()
	label := "ID " + hostnet.FormatID(cfg.Room)
	a.setClientStatus("正在连接 "+label, colorIdle)
	a.logf("正在通过 %s 连接 %s（%s）%s…", cfg.Server, label, cfg.Mode.Label(), what)
	return dialTarget{label: label, public: &cfg, peer: recentKey(text, a.peerPort), remember: a.remembering()}, pwd, true
}

func (a *App) remembering() bool {
	return a.rememberPwd != nil && a.rememberPwd.Checked()
}

func (a *App) copyConnectionInfo() {
	var info string
	if a.publicEnabled() {
		info = fmt.Sprintf("远程协助\nID：%s\n密码：%s", hostnet.FormatID(a.net.room), a.hostPwd)
		if ip := firstLocalIP(); ip != "" {
			info += "\n（同一局域网也可输入 IP：" + ip + "）"
		}
	} else {
		ip := firstLocalIP()
		if ip == "" {
			ip = "（未检测到局域网 IP）"
		}
		if a.hostPort != "" && a.hostPort != "9527" {
			ip = net.JoinHostPort(ip, a.hostPort)
		}
		info = fmt.Sprintf("远程协助（局域网）\nIP：%s\n密码：%s", ip, a.hostPwd)
	}
	// walk's SetText skips EmptyClipboard, so it reports success without
	// taking ownership and the text can silently fail to land (seen after a
	// session's clipboard sync had touched the clipboard). The platform
	// writer empties first with its own owner window; read back to be sure.
	clip := platform.NewClipboard()
	err := clip.SetText(info)
	if err == nil {
		if got, rerr := clip.Text(); rerr != nil || got != info {
			err = fmt.Errorf("写入后读回不一致")
		}
	}
	if err != nil {
		a.logf("复制连接信息失败: %v", err)
		a.flashCopyButton("复制失败")
		return
	}
	a.logf("已复制连接信息到剪贴板")
	a.flashCopyButton("已复制 ✓")
}

// flashCopyButton shows the copy result on the button itself for two
// seconds.
func (a *App) flashCopyButton(text string) {
	if a.copyBtn == nil {
		return
	}
	a.copyGen++
	gen := a.copyGen
	_ = a.copyBtn.SetText(text)
	time.AfterFunc(2*time.Second, func() {
		a.mw.Synchronize(func() {
			if a.copyGen == gen {
				_ = a.copyBtn.SetText("复制")
			}
		})
	})
}

func (a *App) toggleHost() {
	if a.tempBusy {
		return
	}
	if a.tempActive {
		// 停止 = stop being reachable: turn the temporary service off and
		// do not bring the window's host back.
		a.stopTempService(false)
		return
	}
	if a.hostRunning {
		a.stopHost()
		return
	}
	if service.Query().Running {
		a.logf("系统服务正在运行，本机已可被连接；界面里不再重复启动被控端")
		a.refreshHostView()
		return
	}
	a.startHost()
}

// startHost serves viewers from the LAN port and, when a server is
// configured, from the public server at the same time.
func (a *App) startHost() {
	if a.hostRunning || a.tempActive || a.tempBusy {
		return
	}
	port := strings.TrimSpace(a.hostPort)
	if n, err := strconv.Atoi(port); err != nil || n < 1 || n > 65535 {
		a.setHostStatus("端口无效："+port, colorErr)
		return
	}
	if len(a.hostPwd) < 6 {
		a.setHostStatus("访问密码至少 6 位", colorErr)
		a.logf("启动被控端失败：访问密码少于 6 位")
		return
	}
	public := a.publicEnabled()
	var netCfg transport.Config
	publicErr := ""
	if public {
		var err error
		if netCfg, err = a.transportConfig(); err != nil {
			public = false
			publicErr = err.Error()
			a.logf("公网未启用：%v", err)
		}
	}

	ln, lanErr := net.Listen("tcp", ":"+port)
	if lanErr != nil {
		a.logf("局域网监听端口 %s 失败：%v", port, lanErr)
		if !public {
			a.setHostStatus("启动失败：端口 "+port+" 被占用或无权限", colorErr)
			return
		}
	}

	platform.SetVirtualDisplayMode(a.virtualDisplayMode())
	capturer, err := platform.NewCaptureSource(a.captureBackend())
	if err != nil {
		if ln != nil {
			_ = ln.Close()
		}
		a.setHostStatus("初始化抓屏失败: "+err.Error(), colorErr)
		return
	}
	a.logf("采集后端：%s", capturer.BackendName())
	hostCodec := a.codecPref("host")
	go func() {
		// Probing Media Foundation can take a moment; keep it off the UI thread.
		a.logf("视频编码设置：%s；%s", hostCodec, platform.SystemVideoCodecs().Summary())
	}()
	capturer.SetPathCallback(func(path string) {
		a.logf("实际采集路径：%s", path)
	})
	sink := platform.NewInputSink()

	var host *session.Host
	host = session.NewHost(capturer, sink, session.HostOptions{
		Password:         a.hostPwd,
		AllowControl:     a.allowControl,
		AllowClipboard:   a.allowClip,
		Clipboard:        a.clipboard,
		Logf:             a.logf,
		Video:            platform.SystemVideoCodecs(),
		Codec:            hostCodec,
		NoUDP:            !a.udpEnabled("host"),
		InputBlocked:     inputBlockedNotice,
		RequireApproval:  a.requireAccept,
		Approve:          a.approveConnection,
		Audio:            sound.Backend(),
		AllowAudio:       a.allowAudio,
		MuteLocal:        a.muteLocal,
		Privacy:          a.privacyScreen(),
		AllowPrivacy:     a.allowPrivacy,
		LockScreen:       platform.LockScreen,
		LockOnDisconnect: a.lockOnDisc,
		OnPrivacy: func(on, block bool) {
			a.mw.Synchronize(func() {
				if a.host != host {
					return
				}
				a.privacyOn, a.privacyBlock = on, block
				a.refreshHostView()
				if a.panel != nil {
					a.panel.tick()
				}
			})
		},
		OnViewer: func(v session.ViewerInfo, addr string, connected bool) {
			a.mw.Synchronize(func() { a.onViewer(host, v, addr, connected) })
		},
		OnClient: func(addr string, connected bool) {
			a.mw.Synchronize(func() {
				if a.host != host {
					return
				}
				if connected {
					a.controlledBy = describeRemote(addr)
				} else {
					a.controlledBy = ""
				}
				a.refreshHostView()
			})
		},
	})

	merged := hostnet.NewMerged()
	if ln != nil {
		merged.Add(ln)
	}
	if err := host.Serve(merged); err != nil {
		capturer.Close()
		a.setHostStatus("启动失败: "+err.Error(), colorErr)
		a.logf("启动被控端失败: %v", err)
		return
	}

	a.host = host
	a.capturer = capturer
	a.hostMerged = merged
	a.hostStop = make(chan struct{})
	a.hostRunning = true
	a.lanOK = ln != nil
	a.controlledBy = ""
	a.privacyOn, a.privacyBlock = false, false
	a.publicState = publicOff
	a.publicErr = publicErr
	if publicErr != "" {
		a.publicState = publicFailed
	}
	a.cfg.HostPort = port
	if a.lanOK {
		a.logf("被控端已启动：局域网端口 %s", port)
	}
	a.logElevationHint()
	if public {
		a.publicState = publicConnecting
		go a.publicLoop(host, merged, netCfg, a.hostStop)
	}
	a.refreshHostView()
}

// publicLoop registers with the coordination server and keeps retrying
// until it succeeds or the host stops. Once registered, the transport
// listener reconnects by itself.
func (a *App) publicLoop(host *session.Host, merged *hostnet.Merged, cfg transport.Config, stop chan struct{}) {
	a.logf("正在上线：%s，ID %s（%s）", cfg.Server, hostnet.FormatID(cfg.Room), cfg.Mode.Label())
	delay := 3 * time.Second
	for {
		ln, err := transport.Listen(cfg, a.logf)
		select {
		case <-stop:
			if ln != nil {
				_ = ln.Close()
			}
			return
		default:
		}
		if err == nil {
			if merged.Add(ln) {
				a.mw.Synchronize(func() {
					if a.host == host {
						a.publicState = publicOnline
						a.publicErr = ""
						a.refreshHostView()
					}
				})
				a.logf("被控端已上线公网，等待对方连接")
			}
			return
		}
		msg := err.Error()
		a.logf("公网上线失败：%s，%s 后重试", msg, delay)
		a.mw.Synchronize(func() {
			if a.host == host {
				a.publicState = publicFailed
				a.publicErr = msg
				a.refreshHostView()
			}
		})
		select {
		case <-stop:
			return
		case <-time.After(delay):
		}
		if delay < time.Minute {
			delay *= 2
		}
		a.mw.Synchronize(func() {
			if a.host == host && a.publicState == publicFailed {
				a.publicState = publicConnecting
				a.refreshHostView()
			}
		})
	}
}

func (a *App) stopHostQuiet() {
	if a.hostStop != nil {
		close(a.hostStop)
		a.hostStop = nil
	}
	if a.host != nil {
		a.host.Stop() // closes the merged listener and everything in it
		a.host = nil
	}
	if a.capturer != nil {
		a.capturer.Close()
		a.capturer = nil
	}
	a.hostMerged = nil
	a.hostRunning = false
	a.lanOK = false
	a.publicState = publicOff
	a.controlledBy = ""
	a.privacyOn, a.privacyBlock = false, false
	a.closeHostPanel()
}

func (a *App) stopHost() {
	a.stopHostQuiet()
	a.logf("被控端已停止")
	a.refreshHostView()
}

// restartHost applies changed settings to a running host.
func (a *App) restartHost() {
	if a.tempActive {
		a.logf("临时系统服务运行中：新设置在关闭临时服务后生效（或关闭再重新开启临时服务）")
		a.refreshHostView()
		return
	}
	if !a.hostRunning {
		a.refreshHostView()
		return
	}
	a.stopHostQuiet()
	a.logf("设置已更改，重新启动被控端")
	a.startHost()
}

func (a *App) setHostStatus(text string, color walk.Color) {
	a.hostStatus.SetText(text)
	a.hostStatus.SetTextColor(color)
}

// clientSummary describes the live connections, "" when there are none.
func (a *App) clientSummary() string {
	desk := 0
	if a.sessions != nil {
		desk = a.sessions.liveCount()
	}
	files := 0
	for w := range a.fileWins {
		if w.client.Load() != nil {
			files++
		}
	}
	parts := []string{}
	if desk > 0 {
		parts = append(parts, fmt.Sprintf("远程桌面 %d 台", desk))
	}
	if files > 0 {
		parts = append(parts, fmt.Sprintf("文件传输 %d 个", files))
	}
	return strings.Join(parts, " · ")
}

// liveTotal counts live desktop sessions and file transfer connections.
func (a *App) liveTotal() int {
	n := 0
	if a.sessions != nil {
		n = a.sessions.liveCount()
	}
	for w := range a.fileWins {
		if w.client.Load() != nil {
			n++
		}
	}
	return n
}

// updateClientStatus shows how many connections are live.
func (a *App) updateClientStatus() {
	if s := a.clientSummary(); s != "" {
		a.setClientStatus("已连接："+s, colorOK)
		return
	}
	a.setClientStatus("未连接", colorIdle)
}

// reportClient shows an event (a failure, a disconnect) without hiding it
// behind the connection count: the count is appended instead.
func (a *App) reportClient(msg string, color walk.Color) {
	// Reason first: a long line is cut off at the right edge of the badge.
	tip := msg
	if s := a.clientSummary(); s != "" {
		tip += "\n仍连接：" + s
		msg += "（仍连接 " + strconv.Itoa(a.liveTotal()) + " 个）"
	}
	a.setClientStatus(msg, color)
	if a.clientStatus != nil {
		if t, ok := a.clientStatus.(interface{ SetToolTipText(string) error }); ok {
			_ = t.SetToolTipText(tip)
		}
	}
}

// showConnectError pops up a message box for a wrong password, which is
// easy to miss in the status line.
func (a *App) showConnectError(peer string, err error) {
	if err == nil || a.mw == nil {
		return
	}
	switch {
	case errors.Is(err, session.ErrRejected) || strings.Contains(err.Error(), session.ErrRejected.Error()):
		a.msgBox("main", "对方拒绝", "连接 "+peer+" 失败：对方拒绝了这次连接。", walk.MsgBoxIconInformation|walk.MsgBoxOK)
		return
	case errors.Is(err, session.ErrApproveTimeout) || strings.Contains(err.Error(), session.ErrApproveTimeout.Error()):
		a.msgBox("main", "对方未接受", "连接 "+peer+" 失败：对方没有在 30 秒内点击接受，连接已取消。\n\n可以请对方守在电脑前再试一次。", walk.MsgBoxIconInformation|walk.MsgBoxOK)
		return
	}
	if !errors.Is(err, session.ErrBadPassword) && !strings.Contains(err.Error(), session.ErrBadPassword.Error()) {
		return
	}
	a.msgBox("main", "密码错误",
		"连接 "+peer+" 失败：密码错误。\n\n请核对对方窗口上显示的密码（区分大小写）。对方点过「换一个」或重新打开程序后，旧密码就失效了。",
		walk.MsgBoxIconWarning|walk.MsgBoxOK)
	if a.peerPwdEdit != nil {
		a.peerPwdEdit.SetFocus()
		a.peerPwdEdit.SetTextSelection(0, -1)
	}
}

func (a *App) setClientStatus(text string, color walk.Color) {
	// The host-only build has no viewer panel and so no client status.
	if a.clientStatus == nil {
		return
	}
	a.clientStatus.SetText(text)
	a.clientStatus.SetTextColor(color)
	if t, ok := a.clientStatus.(interface{ SetToolTipText(string) error }); ok {
		_ = t.SetToolTipText(text) // the badge may cut a long line off
	}
}

// logf writes to the log file immediately and queues the line for the log
// window. It is safe to call from any goroutine, including the UI thread.
func (a *App) logf(format string, args ...interface{}) {
	msg := fmt.Sprintf(format, args...)
	now := time.Now()
	line := now.Format("2006-01-02 15:04:05") + "  " + msg
	short := now.Format("15:04:05") + "  " + msg
	a.logMu.Lock()
	if a.logF != nil {
		_, _ = fmt.Fprintln(a.logF, line)
	}
	a.logLines = append(a.logLines, short)
	a.logSeq++
	if len(a.logLines) > 3000 {
		a.logLines = append([]string(nil), a.logLines[len(a.logLines)-2000:]...)
	}
	a.logMu.Unlock()
	a.mw.Synchronize(func() {
		a.appendLog(short)
	})
}

func (a *App) openLogFile() {
	dir, err := logDir()
	if err != nil {
		return
	}
	// v1.25: one file per day (mxpy_rd_<yyyymmdd>.log), old ones cleaned
	// up per [log] keep_days / max_mb.
	f, path, err := openDailyLog(dir, "mxpy_rd")
	if err != nil {
		return
	}
	_, _ = fmt.Fprintf(f, "\n===== 启动 v%s，进程 %d =====\n", a.version, os.Getpid())
	a.logF = f
	a.logPath = path
	cfgPath := ""
	if a.fileCfg != nil {
		cfgPath = a.fileCfg.path
		if _, ok := a.fileCfg.str("log", "keep_days"); !ok {
			_ = a.fileCfg.set("log", "keep_days", strconv.Itoa(defaultLogKeepDays))
			_ = a.fileCfg.set("log", "max_mb", strconv.Itoa(defaultLogMaxMB))
		}
	}
	go func() {
		keep, maxMB := logLimits(cfgPath)
		if n := cleanLogs(dir, keep, maxMB, path); n > 0 {
			a.logf("已清理 %d 个旧日志文件（保留 %d 天、最多 %d MB，可在配置文件 [log] 里改）", n, keep, maxMB)
		}
	}()
}

// logDir returns <working directory>/mxpy_rd_logs, falling back to
// %LOCALAPPDATA%\mxpy_rd\mxpy_rd_logs when the working directory is not
// writable (for example when started from Program Files).
func logDir() (string, error) {
	wd, err := os.Getwd()
	if err != nil {
		wd = "."
	}
	dir := filepath.Join(wd, "mxpy_rd_logs")
	if err := os.MkdirAll(dir, 0o755); err == nil {
		return dir, nil
	}
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		return "", err
	}
	dir = filepath.Join(base, "mxpy_rd", "mxpy_rd_logs")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	return dir, nil
}

func (a *App) shutdown() {
	a.closing.Store(true)
	if a.sessions != nil {
		a.sessions.closeAll()
	}
	a.stopHostQuiet()
	a.shutdownTempService()
	a.stopRecentTimer()
	a.saveConfig()
	a.saveNetwork()
	a.closeLogWindow()
	a.logMu.Lock()
	if a.logF != nil {
		_ = a.logF.Close()
		a.logF = nil
	}
	a.logMu.Unlock()
}

func (a *App) saveConfig() {
	dir, err := configDir()
	if err != nil {
		return
	}
	data, err := json.MarshalIndent(a.cfg, "", "  ")
	if err != nil {
		return
	}
	_ = os.WriteFile(filepath.Join(dir, "config.json"), data, 0o644)
}

func loadConfig() config {
	cfg := config{HostPort: "9527", AllowControl: true, LastPort: "9527"}
	dir, err := configDir()
	if err != nil {
		return cfg
	}
	data, err := os.ReadFile(filepath.Join(dir, "config.json"))
	if err != nil {
		return cfg
	}
	_ = json.Unmarshal(data, &cfg)
	if cfg.LastPort == "" {
		cfg.LastPort = "9527"
	}
	if cfg.HostPort == "" {
		cfg.HostPort = "9527"
	}
	return cfg
}

func configDir() (string, error) {
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		var err error
		base, err = os.UserConfigDir()
		if err != nil {
			return "", err
		}
	}
	dir := filepath.Join(base, "mxpy_rd")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	return dir, nil
}

func randomPassword(n int) string {
	const alphabet = "abcdefghjkmnpqrstuvwxyz23456789"
	raw := make([]byte, n)
	if _, err := rand.Read(raw); err != nil {
		return strings.Repeat("a", n)
	}
	out := make([]byte, n)
	for i := range out {
		out[i] = alphabet[int(raw[i])%len(alphabet)]
	}
	return string(out)
}

func localIPs() string {
	ifaces, err := net.Interfaces()
	if err != nil {
		return "未检测到可用的局域网 IP"
	}
	var ips []string
	for _, iface := range ifaces {
		if iface.Flags&net.FlagUp == 0 || iface.Flags&net.FlagLoopback != 0 {
			continue
		}
		addrs, err := iface.Addrs()
		if err != nil {
			continue
		}
		for _, addr := range addrs {
			ipNet, ok := addr.(*net.IPNet)
			if !ok {
				continue
			}
			ip4 := ipNet.IP.To4()
			if ip4 == nil || ip4.IsLoopback() || ip4.IsLinkLocalUnicast() {
				continue
			}
			ips = append(ips, ip4.String())
		}
	}
	if len(ips) == 0 {
		return "未检测到可用的局域网 IP"
	}
	return strings.Join(ips, "   ")
}

// firstLocalIP is the first LAN IPv4 address, or "".
func firstLocalIP() string {
	s := localIPs()
	if strings.Contains(s, "未检测") {
		return ""
	}
	if f := strings.Fields(s); len(f) > 0 {
		return f[0]
	}
	return ""
}

var _ = win.WM_VSCROLL
var _ = rand.Reader
var _ = json.Marshal
var _ = filepath.Join

// virtualDisplayMode is [host] virtual_display: auto (default) or off (v1.23).
func (a *App) virtualDisplayMode() string {
	if a.fileCfg != nil {
		if v, ok := a.fileCfg.str("host", "virtual_display"); ok && v != "" {
			return v
		}
	}
	return "auto"
}

// fixPwdWidth gives the password label one fixed width for both states
// (shown / masked), estimated from the longest text and the label's font size. Text measurement is not used: on some systems it returned the
// whole 4000 px bounds and made the main window extremely wide.
func (a *App) fixPwdWidth(texts ...string) {
	n := 0
	for _, t := range texts {
		if l := len([]rune(t)); l > n {
			n = l
		}
	}
	if n <= 0 {
		return
	}
	if n > 32 {
		n = 32
	}
	pt := 9
	if f := a.pwdText.Font(); f != nil && f.PointSize() > 0 {
		pt = f.PointSize()
	}
	// about 0.75 em per character at 96 DPI (wide letters such as W fit)
	w := a.pwdText.IntFrom96DPI(n*pt*96*3/(72*4) + 8)
	if w != a.pwdTextW {
		a.pwdTextW = w
		_ = a.pwdText.SetMinMaxSizePixels(walk.Size{Width: w}, walk.Size{Width: w, Height: 100000})
	}
}
