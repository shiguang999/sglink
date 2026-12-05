//go:build modern

package ui

import "github.com/lxn/walk"

// The modern build uses a light card-style palette, a colored header and the
// Microsoft YaHei UI font. It still uses native Win32 controls, so it runs on
// Windows 7 as well, but looks noticeably fresher on Windows 10/11.
var activeTheme = themeOptions{
	modern:     true,
	fontFamily: "Microsoft YaHei",
	bodyPt:     9,
	titlePt:    15,
	windowBG:   walk.RGB(243, 244, 246),
	panelBG:    walk.RGB(255, 255, 255),
	accent:     walk.RGB(37, 99, 235),
	accentText: walk.RGB(255, 255, 255),
	text:       walk.RGB(17, 24, 39),
	muted:      walk.RGB(107, 114, 128),
	margin:     14,
	spacing:    10,
	header:     true,
}
