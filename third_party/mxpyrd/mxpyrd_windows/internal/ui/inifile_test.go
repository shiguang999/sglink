//go:build windows

package ui

import (
	"os"
	"strings"
	"testing"
)

func TestParseINI(t *testing.T) {
	data := []byte("\ufeff# comment\n[host]\nAuto_Password = false\npassword = P@ss=word ; not a comment\nquoted = \"hello world\"\n\n[client]\nlast_port = 9720\nenabled = yes\ndisabled = off\n")
	values := parseINI(data)

	cases := []struct {
		key  string
		want string
	}{
		{"host.auto_password", "false"},
		{"host.password", "P@ss=word ; not a comment"},
		{"host.quoted", "hello world"},
		{"client.last_port", "9720"},
		{"client.enabled", "yes"},
	}
	for _, c := range cases {
		if got := values[c.key]; got != c.want {
			t.Errorf("%s = %q, want %q", c.key, got, c.want)
		}
	}

	f := &iniFile{values: values}
	if v, ok := f.boolean("host", "auto_password"); !ok || v {
		t.Errorf("auto_password = %v, %v", v, ok)
	}
	if v, ok := f.boolean("client", "enabled"); !ok || !v {
		t.Errorf("enabled = %v, %v", v, ok)
	}
	if v, ok := f.boolean("client", "disabled"); !ok || v {
		t.Errorf("disabled = %v, %v", v, ok)
	}
	if _, ok := f.boolean("client", "missing"); ok {
		t.Error("missing key reported as present")
	}
}

func TestINISetReplacesExistingKey(t *testing.T) {
	dir := t.TempDir()
	path := dir + "\\cfg.ini"
	src := "; keep me\n[host]\nport = 9527\ncapture = auto\n\n[client]\nlast_ip =\n"
	if err := os.WriteFile(path, []byte(src), 0o644); err != nil {
		t.Fatal(err)
	}
	f := &iniFile{path: path, values: parseINI([]byte(src))}
	if err := f.set("host", "capture", "gdi"); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	want := "; keep me\n[host]\nport = 9527\ncapture = gdi\n\n[client]\nlast_ip =\n"
	if string(got) != want {
		t.Fatalf("got %q want %q", got, want)
	}
	if v, _ := f.str("host", "capture"); v != "gdi" {
		t.Fatalf("in-memory value = %q", v)
	}
}

func TestINISetAppendsMissingKey(t *testing.T) {
	dir := t.TempDir()
	path := dir + "\\cfg.ini"
	// Older config files do not contain the capture key at all.
	src := "[host]\nport = 9527\n\n[client]\nlast_port = 9527\n"
	if err := os.WriteFile(path, []byte(src), 0o644); err != nil {
		t.Fatal(err)
	}
	f := &iniFile{path: path, values: parseINI([]byte(src))}
	if err := f.set("host", "capture", "dxgi"); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(path)
	want := "[host]\nport = 9527\ncapture = dxgi\n\n[client]\nlast_port = 9527\n"
	if string(got) != want {
		t.Fatalf("got %q want %q", got, want)
	}
}

func TestMigrateTempServiceDefault(t *testing.T) {
	old := "[host]\r\nport = 9527\r\n\r\n" + tempServiceCommentV120 + "。未安装系统服务时，\r\n; 弹一次 UAC\r\n; 也可在「设置 → 系统服务 → 管理…」里临时开启。\r\ntemp_service = false\r\n\r\n[client]\r\nlast_port = 9527\r\n"
	out, changed := migrateConfig(old)
	if !changed {
		t.Fatal("v1.20 config not migrated")
	}
	v := parseINI([]byte(out))
	if v["host.temp_service"] != "true" || v["host.port"] != "9527" || v["client.last_port"] != "9527" {
		t.Fatalf("values after migration: %v", v)
	}
	if strings.Contains(out, "v1.20，默认 false") || strings.Contains(out, "\n;") && !strings.Contains(out, "\r\n;") {
		t.Fatalf("migrated text:\n%s", out)
	}
	if _, again := migrateConfig(out); again {
		t.Fatal("migration ran twice")
	}
	// A user's own value under the new comment is left alone.
	user := strings.Replace(defaultConfigTemplate, "temp_service = true", "temp_service = false", 1)
	if _, changed := migrateConfig(user); changed {
		t.Fatal("current template migrated")
	}
	if v := parseINI([]byte(defaultConfigTemplate)); v["host.temp_service"] != "true" || v["host.allow_privacy"] != "true" {
		t.Fatalf("template defaults: temp_service=%q allow_privacy=%q", v["host.temp_service"], v["host.allow_privacy"])
	}
}
