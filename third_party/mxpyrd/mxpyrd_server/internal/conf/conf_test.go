package conf

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func write(t *testing.T, s string) string {
	p := filepath.Join(t.TempDir(), "c.conf")
	if err := os.WriteFile(p, []byte(s), 0o644); err != nil {
		t.Fatal(err)
	}
	return p
}

func TestDefaultsAndMissing(t *testing.T) {
	c, err := Load(filepath.Join(t.TempDir(), "none.conf"), false)
	if err != nil || c.Listen != ":9528" || c.Role != RoleAll || !c.RelayHere() {
		t.Fatalf("%+v %v", c, err)
	}
	if _, err := Load(filepath.Join(t.TempDir(), "none.conf"), true); err == nil {
		t.Fatal("explicit missing file accepted")
	}
}

func TestParse(t *testing.T) {
	c, err := Load(write(t, "\ufeff; 注释\n[server]\nrole = id ; ID 服务\nlisten=:9528\n[id]\nallow_legacy = false\n[relay]\nsecret = 0123456789abcdef\nnodes = 10.0.0.1:9528, tls://r2.example.com:9528\ncheck_interval = 3\npair_timeout = 30s\n"), true)
	if err != nil {
		t.Fatal(err)
	}
	if c.Role != RoleID || c.AllowLegacy || len(c.Nodes) != 2 || c.Nodes[1] != "tls://r2.example.com:9528" ||
		c.CheckInterval != 3*time.Second || c.PairTimeout != 30*time.Second || c.RelayHere() {
		t.Fatalf("%+v", c)
	}
}

func TestValidate(t *testing.T) {
	for _, tc := range []struct{ conf, want string }{
		{"[server]\nrole = relay\n", "secret"},
		{"[server]\nrole = boss\n", "role"},
		{"[relay]\nnodes = a:1\n", "secret"},
		{"[server]\nrole = id\n", "nodes"},
		{"[server]\ntypo = 1\n", "未知"},
		{"[server]\ntls_cert = a.pem\n", "tls_key"},
	} {
		if _, err := Load(write(t, tc.conf), true); err == nil || !strings.Contains(err.Error(), tc.want) {
			t.Errorf("%q: want error with %q, got %v", tc.conf, tc.want, err)
		}
	}
}
