//go:build !modern

package ui

// The classic build keeps the original native Windows look: system font,
// default colors, no header banner.
var activeTheme = themeOptions{
	modern:  false,
	margin:  10,
	spacing: 8,
}
