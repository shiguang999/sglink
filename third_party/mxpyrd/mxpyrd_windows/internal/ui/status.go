//go:build windows

package ui

import (
	"time"

	"github.com/lxn/walk"

	"mxpyrd/internal/platform"
)

// statusLabel is the small subset of a label the application uses for status
// lines. The classic skin uses a plain walk.Label; the modern skin uses a
// colored badge with white text.
type statusLabel interface {
	walk.Widget
	SetText(string) error
	SetTextColor(walk.Color)
}

// statusBadge is a colored pill used by the modern skin. The text is drawn
// by the badge itself on one line, cut with "…" when it does not fit, so it
// always uses the whole width (walk's Label kept its first size and cut
// longer messages off at a word, v1.17.3). The tooltip has the whole text.
type statusBadge struct {
	*walk.Composite
	cw    *walk.CustomWidget
	text  string
	color walk.Color // last SetTextColor, read by the Wails front end
	font  *walk.Font
	brush *walk.SolidColorBrush
	// v1.28: a left click copies the tooltip (the whole status: picture,
	// capture, network…) to the clipboard; copiedUntil shows a note.
	tip         string
	copiedUntil time.Time
}

func newStatusBadge(parent walk.Container, text string, color walk.Color, font *walk.Font) (*statusBadge, error) {
	comp, err := walk.NewComposite(parent)
	if err != nil {
		return nil, err
	}
	layout := walk.NewHBoxLayout()
	_ = layout.SetMargins(walk.Margins{HNear: 10, VNear: 3, HFar: 10, VFar: 3})
	_ = layout.SetSpacing(0)
	_ = layout.SetAlignment(walk.AlignHNearVCenter)
	if err := comp.SetLayout(layout); err != nil {
		comp.Dispose()
		return nil, err
	}
	// One line high: the text area would otherwise take all spare height.
	_ = comp.SetMinMaxSize(walk.Size{Height: 26}, walk.Size{Height: 26})
	b := &statusBadge{Composite: comp, text: text, font: font}
	cw, err := walk.NewCustomWidgetPixels(comp, 0, b.paint)
	if err != nil {
		comp.Dispose()
		return nil, err
	}
	cw.SetPaintMode(walk.PaintNoErase)
	cw.SetInvalidatesOnResize(true)
	if font != nil {
		cw.SetFont(font)
	}
	_ = cw.SetMinMaxSize(walk.Size{Width: 40, Height: 20}, walk.Size{Height: 20})
	b.cw = cw
	click := func(x, y int, button walk.MouseButton) {
		if button == walk.LeftButton {
			b.copyTip()
		}
	}
	cw.MouseDown().Attach(click)
	comp.MouseDown().Attach(click)
	b.SetTextColor(color)
	return b, nil
}

// setHeightPixels gives the badge a fixed height, used to match the button
// beside it.
func (b *statusBadge) setHeightPixels(h int) {
	if h < 20 {
		return
	}
	// The text area sets the badge height: walk lets a container grow
	// past its own maximum when a child can grow, so both are fixed.
	_ = b.Composite.SetMinMaxSizePixels(walk.Size{Height: h}, walk.Size{Height: h})
	inner := h - b.vMarginPixels()
	_ = b.cw.SetMinMaxSizePixels(walk.Size{Width: 40, Height: inner}, walk.Size{Height: inner})
}

// vMarginPixels is the badge's top + bottom padding in pixels.
func (b *statusBadge) vMarginPixels() int {
	m := b.Composite.Layout().Margins()
	return b.Composite.IntFrom96DPI(m.VNear + m.VFar)
}

func (b *statusBadge) paint(canvas *walk.Canvas, _ walk.Rectangle) error {
	bounds := b.cw.ClientBoundsPixels()
	if b.brush != nil {
		_ = canvas.FillRectanglePixels(b.brush, bounds)
	}
	font := b.font
	if font == nil {
		font = b.cw.Font()
	}
	text := b.text
	if time.Now().Before(b.copiedUntil) {
		text = "已复制状态信息到剪贴板"
	}
	return canvas.DrawTextPixels(text, font, walk.RGB(255, 255, 255), bounds,
		walk.TextLeft|walk.TextVCenter|walk.TextSingleLine|walk.TextEndEllipsis|walk.TextNoPrefix)
}

// SetToolTipText puts the tooltip on the text area too, which covers most
// of the badge.
func (b *statusBadge) SetToolTipText(s string) error {
	b.tip = s
	if s != "" {
		s += "\n\n（左键单击复制以上信息）"
	}
	_ = b.cw.SetToolTipText(s)
	return b.Composite.SetToolTipText(s)
}

// copyTip puts the tooltip text (or the line itself) on the clipboard.
func (b *statusBadge) copyTip() {
	s := b.tip
	if s == "" {
		s = b.text
	}
	if s == "" {
		return
	}
	// Not walk.Clipboard: it skips EmptyClipboard, so an older picture on
	// the clipboard stayed what apps pasted. The platform writer empties
	// first with its own owner window (same as the 复制 button).
	clip := platform.NewClipboard()
	if err := clip.SetText(s); err != nil {
		return
	}
	b.copiedUntil = time.Now().Add(1500 * time.Millisecond)
	b.cw.Invalidate()
	time.AfterFunc(1600*time.Millisecond, func() {
		b.cw.Synchronize(func() { b.cw.Invalidate() })
	})
}

func (b *statusBadge) SetText(text string) error {
	b.text = text
	b.cw.Invalidate()
	return nil
}

func (b *statusBadge) SetTextColor(color walk.Color) {
	b.color = color
	brush, err := walk.NewSolidColorBrush(color)
	if err != nil {
		return
	}
	old := b.brush
	b.brush = brush
	b.SetBackground(brush)
	b.cw.Invalidate()
	if old != nil {
		old.Dispose()
	}
}
