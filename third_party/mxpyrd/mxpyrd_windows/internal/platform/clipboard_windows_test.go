//go:build windows

package platform

import "testing"

func TestClipboardTextRoundTrip(t *testing.T) {
	c := NewClipboard()

	original, _ := c.Text()
	defer func() {
		_ = c.SetText(original)
	}()

	want := "局域网剪贴板测试 clipboard 123"
	if err := c.SetText(want); err != nil {
		t.Fatalf("SetText: %v", err)
	}
	got, err := c.Text()
	if err != nil {
		t.Fatalf("Text: %v", err)
	}
	if got != want {
		t.Fatalf("clipboard = %q, want %q", got, want)
	}
}
