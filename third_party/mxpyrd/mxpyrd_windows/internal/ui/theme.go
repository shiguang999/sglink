package ui

import "github.com/lxn/walk"

// themeOptions controls the visual skin of the application. Two build
// variants exist: the classic native look (default) and a modern light theme
// selected with the "modern" build tag. The core UI code is shared.
type themeOptions struct {
	modern     bool
	fontFamily string
	bodyPt     int
	titlePt    int
	windowBG   walk.Color
	panelBG    walk.Color
	accent     walk.Color
	accentText walk.Color
	text       walk.Color
	muted      walk.Color
	margin     int
	spacing    int
	header     bool
}

func (t themeOptions) newFont(pt int, bold bool) *walk.Font {
	if t.fontFamily == "" || pt <= 0 {
		return nil
	}
	style := walk.FontStyle(0)
	if bold {
		style = walk.FontBold
	}
	f, err := walk.NewFont(t.fontFamily, pt, style)
	if err != nil {
		return nil
	}
	return f
}
