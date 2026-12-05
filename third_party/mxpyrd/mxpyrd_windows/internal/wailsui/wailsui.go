//go:build windows

// Package wailsui is the v2.0 front end: the main window, settings and tray
// drawn with Wails v3 (WebView2). It drives internal/ui, which keeps every
// feature and still owns the session, file transfer, log and host windows.
package wailsui

import (
	"embed"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/events"

	"mxpyrd/internal/ui"
)

//go:embed assets
var assets embed.FS

// Svc is bound to the page (Call.ByName("mxpyrd/internal/wailsui.Svc.X")).
type Svc struct {
	a   *ui.App
	app *application.App

	mu       sync.Mutex
	settings *application.WebviewWindow
	remote   *application.WebviewWindow
	pages    map[string]*application.WebviewWindow
	answered bool
}

func (s *Svc) State() (ui.UIState, error) { return s.a.UIState() }
func (s *Svc) Connect(peer, pwd string, remember, files bool) {
	s.a.UIConnect(peer, pwd, remember, files)
}
func (s *Svc) Fill(peer string) (ui.UIFill, error) { return s.a.UIFillRecent(peer) }
func (s *Svc) Recent(peer, action, name string)    { s.a.UIRecentAction(peer, action, name) }
func (s *Svc) NewPassword()                        { s.a.UINewPassword() }
func (s *Svc) ToggleHost()                         { s.a.UIToggleHost() }
func (s *Svc) CopyInfo()                           { s.a.UICopyInfo() }
func (s *Svc) OpenLog()                            { s.openPage("log", "运行日志", "/log.html", 860, 560) }
func (s *Svc) OpenAbout()                          { s.openPage("about", "关于", "/about.html", 560, 620) }
func (s *Svc) LogSince(seq int) ui.UILog           { return s.a.UILogSince(seq) }
func (s *Svc) OpenLogDir()                         { s.a.UIOpenLogDir() }
func (s *Svc) About() ui.UIAboutInfo               { return s.a.UIAbout() }
func (s *Svc) OpenLink(url string)                 { s.a.UIOpenLink(url) }
func (s *Svc) CopyText(text string)                { s.a.UICopyText(text) }

// File transfer, connect prompt and corner panel (bridge_files.go).
func (s *Svc) FileState(id int) (ui.UIFileState, error) { return s.a.UIFileState(id) }
func (s *Svc) FileAction(id int, action, side, name string, names []string, idx []int, all bool) {
	s.a.UIFileAction(id, action, side, name, names, idx, all)
}
func (s *Svc) ApproveState() (ui.UIApproveState, error) { return s.a.UIApproveState() }
func (s *Svc) Approve(accept, audio bool) {
	s.mu.Lock()
	s.answered = true
	s.mu.Unlock()
	s.a.UIApprove(accept, audio)
}
func (s *Svc) PanelState() (ui.UIPanelState, error) { return s.a.UIPanelState() }
func (s *Svc) PanelAction(action string, on bool)   { s.a.UIPanelAction(action, on) }

// Remote session window (v2.0 test4, ui/bridge_remote.go).
func (s *Svc) RemoteState() (ui.UIRemoteState, error) { return s.a.UIRemoteState() }
func (s *Svc) RemoteAction(action string, idx int, id string, x, y int) {
	s.a.UIRemoteAction(action, idx, id, x, y)
}
func (s *Svc) RemoteArea(x, y, w, h int) { s.a.UIRemoteArea(x, y, w, h) }
func (s *Svc) RemoteClose()              { s.a.UIRemoteAction("closeall", -1, "", -1, -1) }

// openRemote shows the session window, creating it the first time. Its
// native handle goes to ui, which parents the picture views to it.
func (s *Svc) openRemote() {
	s.mu.Lock()
	w := s.remote
	if w == nil {
		w = s.app.Window.NewWithOptions(application.WebviewWindowOptions{
			Name: "remote", Title: "远程会话", Width: 1300, Height: 820, MinWidth: 760, MinHeight: 480,
			Frameless: true, BackgroundColour: application.NewRGB(0, 0, 0),
			InitialPosition: application.WindowCentered, URL: "/remote.html",
		})
		w.RegisterHook(events.Common.WindowClosing, func(e *application.WindowEvent) {
			e.Cancel()
			s.RemoteClose()
		})
		s.remote = w
	}
	s.mu.Unlock()
	w.Show()
	w.Focus()
	go func() {
		for i := 0; i < 100; i++ {
			if p := w.NativeWindow(); p != nil {
				s.a.UIRemoteAttach(uintptr(p))
				return
			}
			time.Sleep(50 * time.Millisecond)
		}
	}()
}

func (s *Svc) hideRemote() {
	s.mu.Lock()
	w := s.remote
	s.mu.Unlock()
	if w != nil {
		if w.IsFullscreen() {
			w.UnFullscreen()
		}
		w.Hide()
	}
}

func (s *Svc) fullRemote() {
	s.mu.Lock()
	w := s.remote
	s.mu.Unlock()
	if w != nil {
		w.ToggleFullscreen()
	}
}

func fileName(id int) string { return fmt.Sprintf("file-%d", id) }

// openFile opens the page of a new file transfer window.
func (s *Svc) openFile(id int, peer string) {
	name := fileName(id)
	s.openPageWith(name, application.WebviewWindowOptions{
		Title: "文件传输 - " + peer, Width: 1180, Height: 760, MinWidth: 900, MinHeight: 560,
		URL: fmt.Sprintf("/files.html?id=%d", id), EnableFileDrop: true,
	}, func(w *application.WebviewWindow) {
		w.OnWindowEvent(events.Common.WindowFilesDropped, func(e *application.WindowEvent) {
			if files := e.Context().DroppedFiles(); len(files) > 0 {
				s.a.UIFileAction(id, "drop", "", "", files, nil, false)
			}
		})
		w.OnWindowEvent(events.Common.WindowClosing, func(*application.WindowEvent) {
			s.a.UIFileClose(id)
		})
	})
}

// openApprove shows the connect prompt on top of everything.
func (s *Svc) openApprove() {
	s.mu.Lock()
	s.answered = false
	s.mu.Unlock()
	s.openPageWith("approve", application.WebviewWindowOptions{
		Title: "连接请求", Width: 440, Height: 300, MinWidth: 400, MinHeight: 260,
		URL: "/approve.html", AlwaysOnTop: true,
	}, func(w *application.WebviewWindow) {
		w.OnWindowEvent(events.Common.WindowClosing, func(*application.WindowEvent) {
			s.mu.Lock()
			answered := s.answered
			s.mu.Unlock()
			if !answered {
				s.a.UIApprove(false, false)
			}
		})
	})
}

// panel opens or closes the corner panel (bottom right, not on top).
func (s *Svc) panel(open bool) {
	if !open {
		s.ClosePage("panel")
		return
	}
	opts := application.WebviewWindowOptions{
		Title: "正在被连接", Width: 330, Height: 176, MinWidth: 300, MinHeight: 160,
		URL: "/panel.html",
	}
	if sc := s.app.Screen.GetPrimary(); sc != nil {
		opts.InitialPosition = application.WindowXY
		opts.Screen = sc
		opts.X = sc.WorkArea.Width - opts.Width - 16
		opts.Y = sc.WorkArea.Height - opts.Height - 16
	}
	s.openPageWith("panel", opts, nil)
}

// ClosePage closes the log or About window.
func (s *Svc) ClosePage(name string) {
	s.mu.Lock()
	w := s.pages[name]
	delete(s.pages, name)
	s.mu.Unlock()
	if w != nil {
		w.Close()
	}
}

// openPage opens (or brings up) a single-instance page window.
func (s *Svc) openPage(name, title, url string, w, h int) {
	s.openPageWith(name, application.WebviewWindowOptions{Title: title, URL: url, Width: w, Height: h, MinWidth: 460, MinHeight: 360}, nil)
}

func (s *Svc) openPageWith(name string, o application.WebviewWindowOptions, setup func(*application.WebviewWindow)) {
	s.mu.Lock()
	if s.pages == nil {
		s.pages = map[string]*application.WebviewWindow{}
	}
	if win := s.pages[name]; win != nil {
		s.mu.Unlock()
		win.Show()
		win.Focus()
		return
	}
	o.Name = name
	o.Frameless = true
	o.BackgroundColour = application.NewRGB(15, 21, 36)
	if o.InitialPosition == 0 && o.Screen == nil {
		o.InitialPosition = application.WindowCentered
	}
	win := s.app.Window.NewWithOptions(o)
	s.pages[name] = win
	s.mu.Unlock()
	win.OnWindowEvent(events.Common.WindowClosing, func(*application.WindowEvent) {
		s.mu.Lock()
		if s.pages[name] == win {
			delete(s.pages, name)
		}
		s.mu.Unlock()
	})
	if setup != nil {
		setup(win)
	}
}
func (s *Svc) SettingsLoad() (ui.SetForm, error) { return s.a.UISettingsOpen() }
func (s *Svc) SettingsSet(id int, v string) (ui.SetForm, error) {
	return s.a.UISettingsSet(id, v)
}
func (s *Svc) SettingsClick(id int) (ui.SetForm, error) { return s.a.UISettingsClick(id) }

// SettingsSave saves and closes the settings window when it worked.
func (s *Svc) SettingsSave() (string, error) {
	msg, err := s.a.UISettingsSave()
	if err == nil && msg == "" {
		s.closeSettings()
	}
	return msg, err
}

// SettingsCancel closes the settings window without saving.
func (s *Svc) SettingsCancel() { s.closeSettings() }

func (s *Svc) closeSettings() {
	s.mu.Lock()
	w := s.settings
	s.settings = nil
	s.mu.Unlock()
	s.a.UISettingsClose()
	if w != nil {
		w.Close()
	}
}

// OpenSettings opens (or brings up) the settings window.
func (s *Svc) OpenSettings() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.settings != nil {
		s.settings.Show()
		s.settings.Focus()
		return
	}
	w := s.app.Window.NewWithOptions(application.WebviewWindowOptions{
		Name:             "settings",
		Title:            "设置",
		Width:            780,
		Height:           600,
		MinWidth:         680,
		MinHeight:        480,
		Frameless:        true,
		BackgroundColour: application.NewRGB(15, 21, 36),
		InitialPosition:  application.WindowCentered,
		URL:              "/settings.html",
	})
	w.OnWindowEvent(events.Common.WindowClosing, func(*application.WindowEvent) {
		s.mu.Lock()
		if s.settings == w {
			s.settings = nil
		}
		s.mu.Unlock()
		s.a.UISettingsClose()
	})
	s.settings = w
}

// Quit closes the program (shuts the host down, closes sessions).
func (s *Svc) Quit() { s.a.UIClose() }

// Run shows the Wails main window and returns when the program ends:
// either the page closed it (UIClose → walk shutdown → done) or walk ended
// by itself (e.g. 以管理员身份重新启动).
func Run(a *ui.App, done <-chan struct{}) error {
	icon, _ := assets.ReadFile("assets/icon.png")
	sub, err := fs.Sub(assets, "assets")
	if err != nil {
		return err
	}
	svc := &Svc{a: a}
	app := application.New(application.Options{
		Name:        "墨雪飘影远程",
		Description: "墨雪飘影远程",
		Icon:        icon,
		Services:    []application.Service{application.NewService(svc)},
		Assets:      application.AssetOptions{Handler: application.AssetFileServerFS(sub)},
		Windows: application.WindowsOptions{
			WebviewUserDataPath: userDataPath(),
		},
	})
	svc.app = app
	ui.OpenLogHook = svc.OpenLog
	ui.OpenAboutHook = svc.OpenAbout
	ui.OpenFileHook = svc.openFile
	ui.FileClosedHook = func(id int) { svc.ClosePage(fileName(id)) }
	ui.ApproveHook = svc.openApprove
	ui.PanelHook = svc.panel
	ui.RemoteOpenHook = svc.openRemote
	ui.RemoteCloseHook = svc.hideRemote
	ui.RemoteFullscreenHook = svc.fullRemote

	main := app.Window.NewWithOptions(application.WebviewWindowOptions{
		Name:             "main",
		Title:            "墨雪飘影远程",
		Width:            920,
		Height:           620,
		MinWidth:         800,
		MinHeight:        560,
		Frameless:        true,
		BackgroundColour: application.NewRGB(15, 21, 36),
		InitialPosition:  application.WindowCentered,
		URL:              "/",
	})
	main.RegisterHook(events.Common.WindowClosing, func(e *application.WindowEvent) {
		e.Cancel()
		a.UIClose()
	})

	ui.NoticeHook = func(where string) {
		if where == "remote" {
			return
		}
		main.Show()
		main.Restore()
		main.Focus()
	}

	tray := app.SystemTray.New()
	tray.SetIcon(icon)
	tray.SetTooltip("墨雪飘影远程")
	menu := app.NewMenu()
	menu.Add("打开主界面").OnClick(func(*application.Context) { main.Show(); main.Focus() })
	menu.Add("设置").OnClick(func(*application.Context) { svc.OpenSettings() })
	menu.Add("日志").OnClick(func(*application.Context) { svc.OpenLog() })
	menu.AddSeparator()
	menu.Add("退出").OnClick(func(*application.Context) { a.UIClose() })
	tray.SetMenu(menu)
	tray.OnClick(func() { main.Show(); main.Focus() })

	go func() {
		<-done
		app.Quit()
	}()
	return app.Run()
}

// userDataPath keeps WebView2's cache under %LOCALAPPDATA%\mxpy_rd\webview
// instead of next to the exe (which may be read-only).
func userDataPath() string {
	if d, err := os.UserCacheDir(); err == nil {
		return filepath.Join(d, "mxpy_rd", "webview")
	}
	return ""
}
