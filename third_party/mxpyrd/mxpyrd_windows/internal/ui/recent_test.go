//go:build windows

package ui

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestRecentTouchLastAndReload(t *testing.T) {
	path := filepath.Join(t.TempDir(), "recent.json")
	a := loadRecent(path)
	if err := a.touch("123456789", "", false); err != nil {
		t.Fatal(err)
	}
	if err := a.touch("192.168.1.5", "", false); err != nil {
		t.Fatal(err)
	}
	first := a.list()
	if len(first) != 2 || first[0].Peer != "192.168.1.5" {
		t.Fatalf("unexpected order %+v", first)
	}

	// A second instance sees the file.
	b := loadRecent(path)
	if len(b.list()) != 2 {
		t.Fatalf("second instance read %d entries", len(b.list()))
	}

	// Disconnect: only the time moves, the count does not.
	later := time.Now().Add(2 * time.Minute)
	if err := a.touchLast("123456789", later); err != nil {
		t.Fatal(err)
	}
	got := a.list()
	if got[0].Peer != "123456789" || !got[0].Last.Equal(later) || got[0].Count != 1 {
		t.Fatalf("touchLast: %+v", got[0])
	}
	// Make sure the mtime differs on file systems with coarse timestamps.
	_ = os.Chtimes(path, later, later)

	if !b.reloadIfChanged() {
		t.Fatal("second instance did not notice the change")
	}
	if b.list()[0].Peer != "123456789" {
		t.Fatalf("second instance not reloaded: %+v", b.list())
	}
	if b.reloadIfChanged() {
		t.Fatal("reloaded twice without a change")
	}

	// b renames after a added an entry: a's entry must survive.
	if err := a.touch("987654321", "", false); err != nil {
		t.Fatal(err)
	}
	_ = os.Chtimes(path, later.Add(time.Minute), later.Add(time.Minute))
	if err := b.rename("192.168.1.5", "打印机"); err != nil {
		t.Fatal(err)
	}
	c := loadRecent(path)
	if len(c.list()) != 3 {
		t.Fatalf("an instance overwrote the other's entry: %+v", c.list())
	}
	found := false
	for _, e := range c.list() {
		if e.Peer == "192.168.1.5" && e.Name == "打印机" {
			found = true
		}
	}
	if !found {
		t.Fatal("rename lost")
	}
	// Unknown peers are ignored.
	if err := a.touchLast("nobody", time.Now()); err != nil {
		t.Fatal(err)
	}
}

func TestRecentAgo(t *testing.T) {
	now := time.Date(2026, 11, 25, 15, 0, 0, 0, time.Local)
	cases := map[time.Duration]string{
		10 * time.Second: "刚刚",
		5 * time.Minute:  "5 分钟前",
		59 * time.Minute: "59 分钟前",
		2 * time.Hour:    "今天 13:00",
		20 * time.Hour:   "昨天 19:00",
	}
	for d, want := range cases {
		if got := ago(now.Add(-d), now); got != want {
			t.Errorf("ago(-%v) = %q, want %q", d, got, want)
		}
	}
}

func TestRecentModelLive(t *testing.T) {
	m := &recentModel{
		items: []recentEntry{{Peer: "123456789", Last: time.Now().Add(-time.Hour)}, {Peer: "10.0.0.2", Last: time.Now()}},
		now:   time.Now(),
		live:  map[string]bool{"123456789": true},
	}
	if v := m.Value(0, 2); v != "连接中" {
		t.Fatalf("live row shows %v", v)
	}
	if v, _ := m.Value(1, 2).(string); v != "刚刚" {
		t.Fatalf("idle row shows %v", v)
	}
}

func TestTempSettingsRoundTrip(t *testing.T) {
	in := `{"v":1,"password":"abcdef12","port":"9527","allow_control":true,"allow_clipboard":true,"allow_audio":true,"capture":"gdi","codec":"","public":false}`
	s, err := readTempSettings(strings.NewReader(in))
	if err != nil {
		t.Fatal(err)
	}
	if s.password != "abcdef12" || s.port != "9527" || !s.allowControl || s.codec != "auto" {
		t.Fatalf("unexpected %+v", s)
	}
	for _, bad := range []string{
		`{"password":"123","port":"9527"}`,
		`{"password":"abcdef12","port":"0"}`,
		`{"password":"abcdef12","port":"9527","public":true,"net":{"Mode":"auto"}}`,
		`not json`,
	} {
		if _, err := readTempSettings(strings.NewReader(bad)); err == nil {
			t.Errorf("accepted %s", bad)
		}
	}
}
