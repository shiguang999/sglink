//go:build windows

package ui

import (
	"fmt"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/lxn/walk"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/platform"
	"mxpyrd/internal/platform/sound"
	"mxpyrd/internal/transport"
)

var (
	captureChoices = []struct{ key, label string }{
		{"auto", "自动（推荐，Win8+ 用 DXGI，过慢回退 GDI）"},
		{"gdi", "GDI（兼容性最好）"},
		{"dxgi", "DXGI（GPU 加速）"},
	}
	codecChoices = []struct{ key, label string }{
		{"auto", "自动（推荐，双方支持时用 AV1，否则 H.264）"},
		{"h264", "H.264"},
		{"h265", "H.265（双方都支持时）"},
		{"av1", "AV1（被控端显卡支持时）"},
		{"jpeg", "JPEG（不用视频编码）"},
	}
)

// settingsForm holds the widgets of the settings dialog.
type settingsForm struct {
	dlg *walk.Dialog

	mode       *walk.ComboBox
	server     *walk.LineEdit
	room       *walk.LineEdit
	token      *walk.LineEdit
	stun       *walk.LineEdit
	public     []walk.Widget
	port       *walk.LineEdit
	pwdMode    *walk.ComboBox
	pwd        *walk.LineEdit
	allow      *walk.CheckBox
	clip       *walk.CheckBox
	capture    *walk.ComboBox
	codec      *walk.ComboBox
	udp        *walk.CheckBox
	auto       *walk.CheckBox
	accept     *walk.CheckBox
	audio      *walk.CheckBox
	mute       *walk.CheckBox
	privacy    *walk.CheckBox
	lockDis    *walk.CheckBox
	cliClip    *walk.CheckBox
	cliAud     *walk.CheckBox
	cliUDP     *walk.CheckBox
	recAuto    *walk.CheckBox
	recAud     *walk.CheckBox
	p2pWait    *walk.ComboBox
	p2pChoices []int
	hwDec      *walk.CheckBox
	gpuEnc     *walk.CheckBox
	recDir     *walk.LineEdit
	srvKey     *walk.LineEdit
	logDays    *walk.LineEdit
	logMB      *walk.LineEdit
	errText    *walk.Label
}

// openSettings shows everything the main window no longer does. Changes are
// written to mxpy_rd_config.ini and a running host is restarted when they
// affect it.
func (a *App) openSettings() {
	dlg, err := walk.NewDialog(a.mw)
	if err != nil {
		a.logf("打开设置失败：%v", err)
		return
	}
	if icon, ierr := walk.NewIconFromResourceId(2); ierr == nil {
		_ = dlg.SetIcon(icon)
	}
	defer func() {
		if a.setSess != nil && a.setSess.dlg == dlg {
			return // kept by the Wails settings window (bridge.go)
		}
		a.svcStatus = nil
	}()
	_ = dlg.SetTitle("设置")
	_ = dlg.SetMinMaxSize(walk.Size{Width: 700, Height: 480}, walk.Size{})
	_ = dlg.SetSize(walk.Size{Width: 700, Height: 480})
	if a.bodyFont != nil {
		dlg.SetFont(a.bodyFont)
	}
	root := walk.NewVBoxLayout()
	_ = root.SetMargins(walk.Margins{HNear: 14, VNear: 12, HFar: 14, VFar: 12})
	_ = root.SetSpacing(4)
	_ = dlg.SetLayout(root)

	f := &settingsForm{dlg: dlg}

	// v1.25: four categories (通用 / 安全 / 网络 / 音视频) with a list on the
	// left in the modern style, instead of one page that no longer fitted on
	// 768- and 800-pixel screens.
	body, _ := walk.NewComposite(dlg)
	bodyLayout := walk.NewHBoxLayout()
	_ = bodyLayout.SetMargins(walk.Margins{})
	_ = bodyLayout.SetSpacing(14)
	_ = body.SetLayout(bodyLayout)
	// The category list is one custom-painted widget with a fixed size
	// (walk's CustomWidget takes all the space it is offered otherwise).
	var titles []string
	var pages []*walk.Composite
	selected := 0
	var navCW *walk.CustomWidget
	itemH := 0
	navCW, _ = walk.NewCustomWidgetPixels(body, 0, func(canvas *walk.Canvas, _ walk.Rectangle) error {
		b := navCW.ClientBoundsPixels()
		itemH = navCW.IntFrom96DPI(38)
		pad := navCW.IntFrom96DPI(6)
		// Card and selection with anti-aliased rounded corners (GDI's
		// RoundRect leaves them jagged), then the text on top.
		shapes := []aaShape{{x: 0, y: 0, w: float64(b.Width), h: float64(b.Height),
			r: float64(navCW.IntFrom96DPI(10)), c: a.theme.panelBG}}
		if selected >= 0 && selected < len(titles) {
			shapes = append(shapes, aaShape{x: float64(pad), y: float64(pad + selected*itemH),
				w: float64(b.Width - 2*pad), h: float64(itemH - navCW.IntFrom96DPI(4)),
				r: float64(navCW.IntFrom96DPI(8)), c: a.theme.accent})
		}
		if bmp, err := walk.NewBitmapFromImageForDPI(aaRoundedImage(b.Width, b.Height, a.theme.windowBG, shapes), navCW.DPI()); err == nil {
			_ = canvas.DrawImagePixels(bmp, walk.Point{})
			bmp.Dispose()
		}
		for i, t := range titles {
			r := walk.Rectangle{X: pad, Y: pad + i*itemH, Width: b.Width - 2*pad, Height: itemH - navCW.IntFrom96DPI(4)}
			color := walk.RGB(51, 65, 85)
			if i == selected {
				color = a.theme.accentText
			}
			tr := r
			tr.X += navCW.IntFrom96DPI(14)
			tr.Width -= navCW.IntFrom96DPI(14)
			_ = canvas.DrawTextPixels(t, navCW.Font(), color, tr,
				walk.TextLeft|walk.TextVCenter|walk.TextSingleLine|walk.TextNoPrefix)
		}
		return nil
	})
	navCW.SetPaintMode(walk.PaintNoErase)
	navCW.SetInvalidatesOnResize(true)
	navCW.SetCursor(walk.CursorHand())
	_ = navCW.SetMinMaxSize(walk.Size{Width: 112, Height: 200}, walk.Size{Width: 112})
	content, _ := walk.NewComposite(body)
	contentLayout := walk.NewVBoxLayout()
	_ = contentLayout.SetMargins(walk.Margins{})
	_ = content.SetLayout(contentLayout)

	_ = bodyLayout.SetStretchFactor(content, 1)
	_ = content.SetMinMaxSize(walk.Size{Width: 520}, walk.Size{})
	showPage := func(i int) {
		selected = i
		for j, p := range pages {
			p.SetVisible(j == i)
		}
		navCW.Invalidate()
	}
	navCW.MouseDown().Attach(func(x, y int, button walk.MouseButton) {
		if button != walk.LeftButton || itemH <= 0 {
			return
		}
		// x, y are in pixels for a *Pixels custom widget.
		i := (y - navCW.IntFrom96DPI(6)) / itemH
		if i >= 0 && i < len(pages) {
			showPage(i)
		}
	})
	page := func(title string) *walk.Composite {
		titles = append(titles, title)
		p, _ := walk.NewComposite(content)
		l := walk.NewVBoxLayout()
		_ = l.SetMargins(walk.Margins{HNear: 0, VNear: 4, HFar: 0, VFar: 0})
		_ = l.SetSpacing(4)
		_ = p.SetLayout(l)
		// Greedy across: every page fills the same width, so the list does
		// not move when switching.
		_, _ = walk.NewHSpacer(p)
		pages = append(pages, p)
		return p
	}
	// Plain composites rather than group boxes: walk's GroupBox loses
	// WM_COMMAND notifications (combo selection changes) of its children.
	grid := func(parent walk.Container) (*walk.Composite, *walk.GridLayout) {
		c, _ := walk.NewComposite(parent)
		g := walk.NewGridLayout()
		_ = g.SetMargins(walk.Margins{HNear: 8, VNear: 2, HFar: 0, VFar: 8})
		_ = g.SetSpacing(6)
		_ = c.SetLayout(g)
		_ = g.SetColumnStretchFactor(1, 1)
		return c, g
	}
	section := func(parent walk.Container, text string) {
		l, _ := walk.NewLabel(parent)
		l.SetText(text)
		if fnt, err := walk.NewFont(fontFamilyOr(a.theme.fontFamily), 10, walk.FontBold); err == nil {
			l.SetFont(fnt)
		}
	}
	row := func(c *walk.Composite, g *walk.GridLayout, y int, label string, w walk.Widget, span int) *walk.Label {
		l, _ := walk.NewLabel(c)
		l.SetText(label)
		_ = g.SetRange(l, walk.Rectangle{X: 0, Y: y, Width: 1, Height: 1})
		_ = g.SetRange(w, walk.Rectangle{X: 1, Y: y, Width: span, Height: 1})
		return l
	}
	combo := func(c *walk.Composite, items []string, idx int) *walk.ComboBox {
		cb, _ := walk.NewDropDownBox(c)
		_ = cb.SetModel(items)
		_ = cb.SetCurrentIndex(idx)
		return cb
	}
	// Check boxes go two to a row.
	var pending []struct {
		text string
		v    bool
		out  **walk.CheckBox
	}
	check := func(text string, v bool, out **walk.CheckBox) {
		pending = append(pending, struct {
			text string
			v    bool
			out  **walk.CheckBox
		}{text, v, out})
	}
	flush := func(parent *walk.Composite, g *walk.GridLayout, next *int) {
		for i := 0; i < len(pending); i += 2 {
			rowc, _ := walk.NewComposite(parent)
			rl := walk.NewHBoxLayout()
			_ = rl.SetMargins(walk.Margins{})
			_ = rl.SetSpacing(16)
			_ = rowc.SetLayout(rl)
			for j := i; j < i+2 && j < len(pending); j++ {
				cb, _ := walk.NewCheckBox(rowc)
				cb.SetText(pending[j].text)
				cb.SetChecked(pending[j].v)
				*pending[j].out = cb
			}
			_, _ = walk.NewHSpacer(rowc)
			_ = g.SetRange(rowc, walk.Rectangle{X: 0, Y: *next, Width: 3, Height: 1})
			*next++
		}
		pending = nil
	}
	hrow := func(parent walk.Container) *walk.Composite {
		c, _ := walk.NewComposite(parent)
		l := walk.NewHBoxLayout()
		_ = l.SetMargins(walk.Margins{})
		_ = l.SetSpacing(8)
		_ = c.SetLayout(l)
		return c
	}

	genPage := page("通用")
	secPage := page("安全")
	netPage := page("网络")
	avPage := page("音视频")

	// ---- 通用 ----
	gc, gg := grid(genPage)
	gr := 0
	autoStart := true
	if v, ok := a.fileCfg.boolean("host", "auto_start"); ok {
		autoStart = v
	}
	check("打开程序即可被连接", autoStart, &f.auto)
	flush(gc, gg, &gr)
	svcRow := hrow(genPage)
	_ = svcRow.Layout().SetMargins(walk.Margins{HNear: 8})
	svcLabel, _ := walk.NewLabel(svcRow)
	svcLabel.SetText("系统服务：")
	svcBtn, _ := walk.NewPushButton(svcRow)
	svcBtn.SetText("管理…")
	_ = svcBtn.SetMinMaxSize(walk.Size{Width: 90}, walk.Size{Width: 90})
	svcBtn.SetToolTipText("锁屏、UAC 界面只有系统权限能看到：可开启临时系统服务（本次运行有效，退出即删除），或安装常驻的系统服务（按已保存的设置安装）。")
	a.svcStatus, _ = walk.NewLabel(svcRow)
	_ = svcRow.Layout().(*walk.BoxLayout).SetStretchFactor(a.svcStatus, 1)
	svcBtn.Clicked().Attach(func() { a.chooseServiceAction(svcBtn) })
	a.refreshServiceStatus()
	cfgPath := ""
	if a.fileCfg != nil {
		cfgPath = a.fileCfg.path
	}
	keepDays, maxMB := logLimits(cfgPath)
	logRow := hrow(genPage)
	_ = logRow.Layout().SetMargins(walk.Margins{HNear: 8})
	logLabel, _ := walk.NewLabel(logRow)
	logLabel.SetText("日志：保留")
	f.logDays, _ = walk.NewLineEdit(logRow)
	f.logDays.SetMaxLength(4)
	_ = f.logDays.SetText(strconv.Itoa(keepDays))
	_ = f.logDays.SetMinMaxSize(walk.Size{Width: 44}, walk.Size{Width: 44})
	l2t, _ := walk.NewLabel(logRow)
	l2t.SetText("天，目录最多")
	f.logMB, _ = walk.NewLineEdit(logRow)
	f.logMB.SetMaxLength(6)
	_ = f.logMB.SetText(strconv.Itoa(maxMB))
	_ = f.logMB.SetMinMaxSize(walk.Size{Width: 56}, walk.Size{Width: 56})
	l3t, _ := walk.NewLabel(logRow)
	l3t.SetText("MB（启动时清理）")
	_, _ = walk.NewHSpacer(logRow)
	openLogs, _ := walk.NewPushButton(logRow)
	openLogs.SetText("打开目录")
	openLogs.Clicked().Attach(func() {
		if dir, err := logDir(); err == nil {
			_ = openPath(dir)
		}
	})
	_, _ = walk.NewVSpacer(genPage)

	// ---- 安全 ----
	section(secPage, "本机被控")
	hc, hg := grid(secPage)
	pwdIdx := 0
	if a.fixedPwd {
		pwdIdx = 1
	}
	f.pwdMode = combo(hc, []string{"每次启动随机生成", "固定密码"}, pwdIdx)
	row(hc, hg, 0, "访问密码：", f.pwdMode, 1)
	f.pwd, _ = walk.NewLineEdit(hc)
	f.pwd.SetMaxLength(64)
	f.pwd.SetCueBanner("至少 6 位")
	if a.fixedPwd {
		_ = f.pwd.SetText(a.hostPwd)
	}
	f.pwd.SetPasswordMode(true)
	row(hc, hg, 1, "固定密码：", f.pwd, 1)
	pwdEye := newEyeButton(hc, false, func(show bool) { setEditMasked(f.pwd, !show) })
	_ = hg.SetRange(pwdEye, walk.Rectangle{X: 2, Y: 1, Width: 1, Height: 1})
	refreshPwd := func() { f.pwd.SetEnabled(f.pwdMode.CurrentIndex() == 1) }
	f.pwdMode.CurrentIndexChanged().Attach(refreshPwd)
	refreshPwd()
	hr := 2
	check("允许对方控制鼠标和键盘", a.allowControl, &f.allow)
	check("允许同步剪贴板（文本）", a.allowClip, &f.clip)
	flush(hc, hg, &hr)
	check("每次连接需本机点击接受（30 秒不接受自动拒绝）", a.requireAccept, &f.accept)
	flush(hc, hg, &hr) // the long one keeps its own row
	check("允许对方开启隐私屏（本机黑屏）", a.allowPrivacy, &f.privacy)
	check("断开后自动锁屏", a.lockOnDisc, &f.lockDis)
	flush(hc, hg, &hr)
	f.lockDis.SetToolTipText("能控制本机的对方断开后，本机自动锁屏（Win+L 的效果）。只看不控的连接、文件传输、本机自己点「断开」或退出程序时不锁")
	if ok, why := a.privacyScreen().Supported(); !ok {
		f.privacy.SetToolTipText("本机不支持隐私屏：" + why)
	} else {
		f.privacy.SetToolTipText("对方控制本机时，可在工具栏「隐私屏」让本机显示器黑屏（显示「正在被远程协助，屏幕已隐藏」），并可选屏蔽本机键盘鼠标；断开后自动恢复。本机用户随时可按 " + a.privacyScreen().ExitKeyText() + " 退出。只看不控时不可用")
	}
	f.accept.SetToolTipText("每个连接都要本机用户点「接受」。临时系统服务没有界面无法弹出提示，所以开启后会关闭临时系统服务（锁屏 / UAC 界面无法远程查看）")
	if !hostOnly {
		section(secPage, "控制别人")
		cc, cg := grid(secPage)
		cr := 0
		check("连接时同步剪贴板（文本）", a.clientClip, &f.cliClip)
		flush(cc, cg, &cr)
	}
	_, _ = walk.NewVSpacer(secPage)

	// ---- 网络 ----
	section(netPage, "公网")
	nc, ng := grid(netPage)
	modeItems := make([]string, len(networkModes))
	modeIdx := 0
	for i, m := range networkModes {
		modeItems[i] = networkModeMenuLabel(m)
		if m == a.net.mode {
			modeIdx = i
		}
	}
	f.mode = combo(nc, modeItems, modeIdx)
	row(nc, ng, 0, "连接方式：", f.mode, 2)
	f.server, _ = walk.NewLineEdit(nc)
	f.server.SetCueBanner("中转服务器，例如 tls://remote.example.com:9528")
	_ = f.server.SetText(a.net.server)
	l1 := row(nc, ng, 1, "服务器：", f.server, 2)
	f.room, _ = walk.NewLineEdit(nc)
	f.room.SetCueBanner("留空自动生成 9 位数字")
	_ = f.room.SetText(a.net.room)
	f.room.SetMaxLength(64)
	l2 := row(nc, ng, 2, "本机 ID：", f.room, 2)
	f.token, _ = walk.NewLineEdit(nc)
	f.token.SetCueBanner("两端必须一致，至少 16 位")
	f.token.SetPasswordMode(true)
	_ = f.token.SetText(a.net.token)
	f.token.SetMaxLength(256)
	tokenBtns, _ := walk.NewComposite(nc)
	tbl := walk.NewHBoxLayout()
	_ = tbl.SetMargins(walk.Margins{})
	_ = tbl.SetSpacing(4)
	_ = tokenBtns.SetLayout(tbl)
	newEyeButton(tokenBtns, false, func(show bool) { setEditMasked(f.token, !show) })
	genTok, _ := walk.NewPushButton(tokenBtns)
	genTok.SetText("生成")
	genTok.SetToolTipText("生成新的随机配对凭据（对方也要改成同一个）")
	l3 := row(nc, ng, 3, "配对凭据：", f.token, 1)
	_ = ng.SetRange(tokenBtns, walk.Rectangle{X: 2, Y: 3, Width: 1, Height: 1})
	f.stun, _ = walk.NewLineEdit(nc)
	f.stun.SetCueBanner("可留空，中转服务器自带 STUN")
	_ = f.stun.SetText(a.net.stun)
	l4 := row(nc, ng, 4, "额外 STUN：", f.stun, 2)
	f.srvKey, _ = walk.NewLineEdit(nc)
	f.srvKey.SetCueBanner("服务器设了准入密钥时填写，向服务器管理员要")
	f.srvKey.SetPasswordMode(true)
	_ = f.srvKey.SetText(a.net.key)
	f.srvKey.SetMaxLength(256)
	l5 := row(nc, ng, 5, "服务器密钥：", f.srvKey, 1)
	keyEye := newEyeButton(nc, false, func(show bool) { setEditMasked(f.srvKey, !show) })
	_ = ng.SetRange(keyEye, walk.Rectangle{X: 2, Y: 5, Width: 1, Height: 1})
	// v1.28: [network] p2p_timeout (v1.22.2) in the dialog; the side that
	// starts the connection decides.
	p2pSecs := int(a.net.nics.timeout / time.Second)
	if p2pSecs <= 0 {
		p2pSecs = 12
	}
	f.p2pChoices = []int{3, 6, 12, 20, 30, 60}
	found := false
	for _, v := range f.p2pChoices {
		if v == p2pSecs {
			found = true
		}
	}
	if !found {
		f.p2pChoices = append(f.p2pChoices, p2pSecs)
		sort.Ints(f.p2pChoices)
	}
	p2pItems := make([]string, len(f.p2pChoices))
	p2pIdx := 0
	for i, v := range f.p2pChoices {
		p2pItems[i] = fmt.Sprintf("%d 秒", v)
		if v == 12 {
			p2pItems[i] += "（默认）"
		}
		if v == p2pSecs {
			p2pIdx = i
		}
	}
	f.p2pWait = combo(nc, p2pItems, p2pIdx)
	f.p2pWait.SetToolTipText("用 ID 连接时最多等 P2P 穿透多久，打不通就改走服务器中转；以发起连接的一方为准。经常打不通的网络可以调短")
	l6 := row(nc, ng, 6, "P2P 穿透最多等：", f.p2pWait, 2)
	f.public = []walk.Widget{l1, f.server, l2, f.room, l3, f.token, tokenBtns, l4, f.stun, l5, f.srvKey, keyEye, l6, f.p2pWait}
	genTok.Clicked().Attach(func() { _ = f.token.SetText(randomToken()) })
	refreshMode := func() {
		public := networkModes[maxInt(f.mode.CurrentIndex(), 0)].Public()
		for _, w := range f.public {
			w.SetEnabled(public)
		}
	}
	f.mode.CurrentIndexChanged().Attach(refreshMode)
	refreshMode()
	section(netPage, "局域网与传输")
	portRow := hrow(netPage)
	_ = portRow.Layout().SetMargins(walk.Margins{HNear: 8, VFar: 4})
	portLabel, _ := walk.NewLabel(portRow)
	portLabel.SetText("局域网端口：")
	f.port, _ = walk.NewLineEdit(portRow)
	f.port.SetMaxLength(5)
	_ = f.port.SetText(a.hostPort)
	_ = f.port.SetMinMaxSize(walk.Size{Width: 80}, walk.Size{Width: 80})
	_, _ = walk.NewHSpacer(portRow)
	tc, tg := grid(netPage)
	tr := 0
	check("被控时画面走 UDP + 纠错码（不通自动回 TCP）", a.udpEnabled("host"), &f.udp)
	flush(tc, tg, &tr)
	if !hostOnly {
		check("控制别人时画面走 UDP + 纠错码", a.udpEnabled("client"), &f.cliUDP)
		flush(tc, tg, &tr)
	}
	_, _ = walk.NewVSpacer(netPage)

	// ---- 音视频 ----
	section(avPage, "画面")
	vc, vg := grid(avPage)
	capIdx := 0
	for i, c := range captureChoices {
		if c.key == a.captureKey() {
			capIdx = i
		}
	}
	f.capture = combo(vc, labels(captureChoices), capIdx)
	row(vc, vg, 0, "抓屏方式：", f.capture, 2)
	codecIdx := 0
	for i, c := range codecChoices {
		if c.key == strings.ToLower(a.codecPref("host")) {
			codecIdx = i
		}
	}
	f.codec = combo(vc, labels(codecChoices), codecIdx)
	row(vc, vg, 1, "画面编码：", f.codec, 2)
	{
		ec, eg := grid(avPage)
		er := 0
		check("被控时用显卡直接编码（显存直编）", a.gpuEncode, &f.gpuEnc)
		flush(ec, eg, &er)
		f.gpuEnc.SetToolTipText("画面不拷回内存，直接在显卡里转换颜色并编码（NVIDIA / AMD / Intel 硬件编码），省 CPU、帧率更高。需要 DXGI 抓屏；真彩、隐私屏、缩小分辨率时自动用普通方式；出错自动改回普通方式")
	}
	if !hostOnly {
		hc, hg := grid(avPage)
		hr := 0
		check("控制别人时用显卡解码和绘制（硬件加速）", a.hwDecode, &f.hwDec)
		flush(hc, hg, &hr)
		f.hwDec.SetToolTipText("用显卡（D3D11VA）解码 H.264 / H.265 / AV1，并由显卡直接画到窗口上，省 CPU；个别显卡驱动可能花屏，打不开或出错时自动改用软件。真彩画面多数显卡解不了，会自动用软件。下次连接生效")
	}
	section(avPage, "声音")
	ac, ag := grid(avPage)
	ar := 0
	check("允许对方听到本机声音", a.allowAudio, &f.audio)
	check("远程时本机静音", a.muteLocal, &f.mute)
	flush(ac, ag, &ar)
	if !hostOnly {
		check("控制别人时播放对方声音", a.clientAudio, &f.cliAud)
		flush(ac, ag, &ar)
		if sound.Backend() == nil {
			f.cliAud.SetEnabled(false)
		}
		f.cliAud.SetToolTipText("对方是 v1.19 起时可听到对方电脑的声音；会话工具栏「声音」按钮可随时开关")
	}
	if sound.Backend() == nil {
		f.audio.SetEnabled(false)
		f.mute.SetEnabled(false)
	}
	f.audio.SetToolTipText("把本机正在播放的声音（默认播放设备）传给控制端；连接浮窗里可以随时开关")
	f.mute.SetToolTipText("对方在听本机声音时，本机扬声器静音，断开后恢复（个别声卡驱动静音后对方也听不到，遇到请关闭）")
	if !hostOnly {
		section(avPage, "录屏（控制别人时）")
		rc, rg := grid(avPage)
		rr := 0
		check("连接后自动录屏", a.recAuto, &f.recAuto)
		check("录屏包含对方声音", a.recAudio, &f.recAud)
		flush(rc, rg, &rr)
		f.recAuto.SetToolTipText("连上就开始录，断开时保存。收到的画面原样存成 MP4，不重新编码；JPEG 画面不能录")
		f.recAud.SetToolTipText("需要正在播放对方声音（会话工具栏「声音：开」）")
		recRow := hrow(avPage)
		_ = recRow.Layout().SetMargins(walk.Margins{HNear: 8})
		recLabel, _ := walk.NewLabel(recRow)
		recLabel.SetText("录屏目录：")
		f.recDir, _ = walk.NewLineEdit(recRow)
		_ = f.recDir.SetText(a.recDir)
		f.recDir.SetCueBanner("留空 = 程序目录下的 mxpy_rd_recordvideo")
		openRec, _ := walk.NewPushButton(recRow)
		openRec.SetText("打开")
		openRec.Clicked().Attach(func() {
			if dir, err := recordDir(strings.TrimSpace(f.recDir.Text())); err == nil {
				_ = openPath(dir)
			} else {
				a.logf("录屏目录不可用：%v", err)
			}
		})
		_ = recRow.Layout().(*walk.BoxLayout).SetStretchFactor(f.recDir, 1)
	}
	_, _ = walk.NewVSpacer(avPage)
	showPage(0)

	f.errText, _ = walk.NewLabel(dlg)
	f.errText.SetTextColor(colorErr)

	btns, _ := walk.NewComposite(dlg)
	bl := walk.NewHBoxLayout()
	_ = bl.SetMargins(walk.Margins{})
	_ = btns.SetLayout(bl)
	if a.fileCfg != nil && a.fileCfg.path != "" {
		p := a.mutedLabel(btns, "配置文件："+a.fileCfg.path)
		_ = p.SetToolTipText(a.fileCfg.path)
	}
	_, _ = walk.NewHSpacer(btns)
	ok, _ := walk.NewPushButton(btns)
	ok.SetText("确定")
	cancel, _ := walk.NewPushButton(btns)
	cancel.SetText("取消")
	_ = dlg.SetDefaultButton(ok)
	_ = dlg.SetCancelButton(cancel)
	cancel.Clicked().Attach(func() { dlg.Cancel() })
	ok.Clicked().Attach(func() {
		if msg := a.applySettings(f); msg != "" {
			f.errText.SetText(msg)
			return
		}
		dlg.Accept()
	})

	if a.theme.modern {
		applyFontTree(dlg, a.bodyFont)
	}
	showPage(0)
	// Reserve the tallest page's height once the dialog is on screen (sizes
	// of hidden windows read as zero, and the fonts are final by then): a
	// taller page shown later would grow the dialog, and walk never shrinks
	// it back.
	dlg.Starting().Attach(func() {
		dlg.Synchronize(func() {
			maxH := 0
			for i, p := range pages {
				showPage(i)
				if h := p.MinSizeHint().Height; h > maxH {
					maxH = h
				}
			}
			_ = content.SetMinMaxSizePixels(walk.Size{Width: content.IntFrom96DPI(520), Height: maxH}, walk.Size{Height: maxH})
			for _, p := range pages {
				_ = p.SetMinMaxSizePixels(walk.Size{}, walk.Size{Height: maxH})
			}
			showPage(0)
			// Then freeze the dialog: walk can still decide a page needs more
			// room when it measures wrapped check box text at a narrow width
			// (16:22 report: 安全 grew the dialog to the bottom of the screen).
			sz := dlg.SizePixels()
			_ = dlg.SetMinMaxSizePixels(sz, sz)
		})
	})
	if a.settingsSink != nil {
		a.settingsSink(dlg, f, titles, pages)
		return
	}
	dlg.Run()
}

// applySettings validates the form, saves it and applies it. It returns an
// error message to show in the dialog, or "".
func (a *App) applySettings(f *settingsForm) string {
	mode := networkModes[maxInt(f.mode.CurrentIndex(), 0)]
	n := a.net
	n.mode = mode
	n.server = strings.TrimSpace(f.server.Text())
	n.room = strings.Join(strings.Fields(f.room.Text()), "")
	n.token = strings.TrimSpace(f.token.Text())
	n.key = strings.TrimSpace(f.srvKey.Text())
	n.stun = strings.TrimSpace(f.stun.Text())
	if i := f.p2pWait.CurrentIndex(); i >= 0 && i < len(f.p2pChoices) {
		n.nics.timeout = time.Duration(f.p2pChoices[i]) * time.Second
	}
	if mode.Public() && n.server != "" {
		if n.room == "" {
			n.room = hostnet.NewID()
		}
		if _, err := buildTransportConfig(n, n.room); err != nil {
			return "网络设置：" + err.Error()
		}
	}

	for _, e := range []*walk.LineEdit{f.logDays, f.logMB} {
		if v, err := strconv.Atoi(strings.TrimSpace(e.Text())); err != nil || v < 0 {
			return "日志保留天数和大小要填 0 或正整数"
		}
	}
	port := strings.TrimSpace(f.port.Text())
	if p, err := strconv.Atoi(port); err != nil || p < 1 || p > 65535 {
		return "局域网端口无效"
	}
	fixed := f.pwdMode.CurrentIndex() == 1
	pwd := strings.TrimSpace(f.pwd.Text())
	if fixed && len(pwd) < 6 {
		return "固定密码至少 6 位"
	}
	capture := captureChoices[maxInt(f.capture.CurrentIndex(), 0)].key
	codec := codecChoices[maxInt(f.codec.CurrentIndex(), 0)].key
	if a.tempActive {
		// The temporary service's agent got the password when it started
		// and cannot be told about a new one (v1.20).
		if (fixed && pwd != a.hostPwd) || (!fixed && a.fixedPwd) {
			return "临时系统服务运行中，不能修改密码；请先在「系统服务 → 管理…」关闭临时服务"
		}
	}

	// Decide whether a running host has to restart before changing state.
	restart := n.mode != a.net.mode || n.server != a.net.server || n.room != a.net.room ||
		n.token != a.net.token || n.key != a.net.key || n.stun != a.net.stun || port != a.hostPort ||
		capture != a.captureKey() || codec != strings.ToLower(a.codecPref("host")) ||
		f.udp.Checked() != a.udpEnabled("host") || f.gpuEnc.Checked() != a.gpuEncode
	hostChanged := restart || f.allow.Checked() != a.allowControl || f.clip.Checked() != a.allowClip ||
		f.audio.Checked() != a.allowAudio || f.mute.Checked() != a.muteLocal ||
		f.privacy.Checked() != a.allowPrivacy || f.lockDis.Checked() != a.lockOnDisc

	set := func(section, key, value string) {
		if a.fileCfg == nil || a.fileCfg.path == "" {
			return
		}
		if err := a.fileCfg.set(section, key, value); err != nil {
			a.logf("保存设置 [%s] %s 失败：%v", section, key, err)
		}
	}

	a.net = n
	a.saveNetwork()
	set("network", "p2p_timeout", strconv.Itoa(int(n.nics.timeout/time.Second)))

	a.hostPort = port
	a.cfg.HostPort = port
	set("host", "port", port)
	set("host", "auto_password", strconv.FormatBool(!fixed))
	if fixed {
		set("host", "password", pwd)
	}
	switch {
	case fixed && pwd != a.hostPwd:
		a.setHostPassword(pwd)
	case !fixed && a.fixedPwd:
		a.setHostPassword(randomPassword(10))
	}
	a.fixedPwd, a.autoPwd = fixed, !fixed

	a.allowControl = f.allow.Checked()
	a.allowClip = f.clip.Checked()
	a.cfg.AllowControl = a.allowControl
	a.cfg.HostClipboardOff = !a.allowClip
	set("host", "allow_control", strconv.FormatBool(a.allowControl))
	set("host", "allow_clipboard", strconv.FormatBool(a.allowClip))
	if a.host != nil {
		a.host.SetAllowControl(a.allowControl)
		a.host.SetAllowClipboard(a.allowClip)
	}
	a.capture = capture
	set("host", "capture", capture)
	// A codec picked here replaces a -codec given on the command line.
	a.codec = ""
	set("host", "codec", codec)
	a.gpuEncode = f.gpuEnc.Checked()
	set("host", "gpu_encode", strconv.FormatBool(a.gpuEncode))
	platform.SetGPUEncode(a.gpuEncode)
	set("client", "codec", codec)
	set("host", "udp", strconv.FormatBool(f.udp.Checked()))
	set("host", "auto_start", strconv.FormatBool(f.auto.Checked()))
	if v, err := strconv.Atoi(strings.TrimSpace(f.logDays.Text())); err == nil && v >= 0 {
		set("log", "keep_days", strconv.Itoa(v))
	}
	if v, err := strconv.Atoi(strings.TrimSpace(f.logMB.Text())); err == nil && v >= 0 {
		set("log", "max_mb", strconv.Itoa(v))
	}
	acceptOn := f.accept.Checked() && !a.requireAccept
	a.requireAccept = f.accept.Checked()
	set("host", "require_accept", strconv.FormatBool(a.requireAccept))
	if a.host != nil {
		a.host.SetRequireApproval(a.requireAccept)
	}
	a.allowPrivacy = f.privacy.Checked()
	set("host", "allow_privacy", strconv.FormatBool(a.allowPrivacy))
	if a.host != nil {
		a.host.SetAllowPrivacy(a.allowPrivacy)
	}
	a.lockOnDisc = f.lockDis.Checked()
	set("host", "lock_on_disconnect", strconv.FormatBool(a.lockOnDisc))
	if a.host != nil {
		a.host.SetLockOnDisconnect(a.lockOnDisc)
	}
	audioChanged := a.allowAudio != f.audio.Checked()
	a.allowAudio = f.audio.Checked()
	a.muteLocal = f.mute.Checked()
	set("host", "allow_audio", strconv.FormatBool(a.allowAudio))
	set("host", "mute_local", strconv.FormatBool(a.muteLocal))
	if a.host != nil {
		if audioChanged {
			a.host.SetAllowAudio(a.allowAudio)
		}
		a.host.SetMuteLocal(a.muteLocal)
	}
	if a.panel != nil && a.host != nil && a.panel.audio != nil {
		a.panel.audio.SetChecked(a.host.SessionAudio())
	}

	if f.cliClip != nil {
		a.clientClip = f.cliClip.Checked()
		a.cfg.ClientClipboardOff = !a.clientClip
		set("client", "clipboard", strconv.FormatBool(a.clientClip))
		set("client", "udp", strconv.FormatBool(f.cliUDP.Checked()))
		a.clientAudio = f.cliAud.Checked()
		set("client", "audio", strconv.FormatBool(a.clientAudio))
		a.recAuto = f.recAuto.Checked()
		a.recAudio = f.recAud.Checked()
		a.recDir = strings.TrimSpace(f.recDir.Text())
		set("client", "record_auto", strconv.FormatBool(a.recAuto))
		set("client", "record_audio", strconv.FormatBool(a.recAudio))
		set("client", "record_dir", a.recDir)
		a.hwDecode = f.hwDec.Checked()
		set("client", "hw_decode", strconv.FormatBool(a.hwDecode))
		platform.SetHardwareDecode(a.hwDecode)
		if a.sessions != nil {
			a.sessions.setClipboardEnabled(a.clientClip)
		}
	}
	a.saveConfig()
	a.logf("设置已保存")

	if acceptOn && a.tempActive {
		// The accept prompt needs this window's host: the temporary
		// service (no window) gives way.
		a.logf("已开启「每次连接需本机点击接受」：关闭临时系统服务，改由本窗口作为被控端（锁屏 / UAC 界面无法远程查看）")
		a.tempNote = "已开启「每次连接需本机点击接受」，临时系统服务已关闭（锁屏 / UAC 界面无法远程查看）"
		a.stopTempService(true)
		hostChanged = false
	}
	if a.tempActive && hostChanged {
		a.logf("临时系统服务运行中：被控端相关的新设置在关闭临时服务后生效（或关闭再重新开启临时服务）")
	}
	if restart && a.hostRunning {
		a.restartHost()
	} else {
		a.refreshHostView()
	}
	return ""
}

// captureKey is the capture backend as a config value.
func (a *App) captureKey() string {
	switch a.captureBackend() {
	case parseCaptureBackend("gdi"):
		return "gdi"
	case parseCaptureBackend("dxgi"):
		return "dxgi"
	}
	return "auto"
}

func labels(items []struct{ key, label string }) []string {
	out := make([]string, len(items))
	for i, it := range items {
		out[i] = it.label
	}
	return out
}

func maxInt(a, b int) int {
	if a > b {
		return a
	}
	return b
}

func fontFamilyOr(f string) string {
	if f == "" {
		return "Microsoft YaHei"
	}
	return f
}

// applyFontTree sets font on every control below c.
func applyFontTree(c walk.Container, font *walk.Font) {
	if font == nil {
		return
	}
	for i := 0; i < c.Children().Len(); i++ {
		w := c.Children().At(i)
		if l, ok := w.(*walk.Label); ok && l.Font() != nil && l.Font().Bold() {
			continue
		}
		w.SetFont(font)
		if sub, ok := w.(walk.Container); ok {
			applyFontTree(sub, font)
		}
	}
}

var _ = transport.ModeLAN
