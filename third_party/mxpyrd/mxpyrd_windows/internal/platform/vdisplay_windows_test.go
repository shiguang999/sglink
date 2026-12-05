//go:build windows

package platform

import (
	"strings"
	"testing"
	"unsafe"
)

func TestVDDStructSizes(t *testing.T) {
	want := uintptr(28)
	if unsafe.Sizeof(uintptr(0)) == 8 {
		want = 32
	}
	if got := unsafe.Sizeof(spDevinfoData{}); got != want {
		t.Fatalf("SP_DEVINFO_DATA size %d, want %d", got, want)
	}
	if got := unsafe.Sizeof(spPropchangeParams{}); got != 20 {
		t.Fatalf("SP_PROPCHANGE_PARAMS size %d, want 20", got)
	}
	if _, err := vddFiles.ReadFile("vdd/MttVDD.inf"); err != nil {
		t.Fatal(err)
	}
}

func TestVDDNotNeededWithMonitor(t *testing.T) {
	if monitorCount() == 0 {
		t.Skip("no monitor")
	}
	c := &Capturer{}
	if r := c.AcquireVirtualDisplay(t.Logf, 0, 0); r != nil {
		t.Fatal("plugged a virtual display although a monitor exists")
	}
}

func TestVDDSettingsXML(t *testing.T) {
	x := vddSettingsXML(2560, 1440)
	first := strings.Index(x, "<width>2560</width><height>1440</height>")
	if first < 0 || first > strings.Index(x, "<width>1920</width><height>1080</height>") {
		t.Fatal("wanted mode is not first")
	}
	if strings.Count(x, "<width>2560</width><height>1440</height>") != 1 {
		t.Fatal("duplicate mode")
	}
	if !strings.Contains(x, vddSettingsMark) {
		t.Fatal("no mark")
	}
}

func TestPickVDMode(t *testing.T) {
	if w, h, _ := pickVDMode(3841, 2160); w != 3840 || h != 2160 {
		t.Fatalf("got %dx%d", w, h)
	}
	if w, h, _ := pickVDMode(10000, 5000); w != 7680 || h != 4320 {
		t.Fatalf("got %dx%d", w, h)
	}
}
