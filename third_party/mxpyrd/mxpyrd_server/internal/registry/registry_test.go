package registry

import (
	"errors"
	"path/filepath"
	"testing"
)

func TestRequestAndClaim(t *testing.T) {
	path := filepath.Join(t.TempDir(), "ids.json")
	r, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	id, err := r.RequestID("pubA", "123456789")
	if err != nil || id != "123456789" {
		t.Fatalf("free wanted ID: %q %v", id, err)
	}
	if again, _ := r.RequestID("pubA", ""); again != id {
		t.Fatalf("same device got %q", again)
	}
	idB, _ := r.RequestID("pubB", "123456789")
	if idB == id || !validID(idB) {
		t.Fatalf("second device got %q", idB)
	}
	if bad, _ := r.RequestID("pubC", "012"); !validID(bad) {
		t.Fatalf("malformed wanted ID should be replaced, got %q", bad)
	}
	if err := r.ClaimKey("keyA", id, "pubA"); err != nil {
		t.Fatal(err)
	}
	if err := r.ClaimKey("keyA", idB, "pubB"); !errors.Is(err, ErrTaken) {
		t.Fatalf("other device on key: %v", err)
	}
	if err := r.ClaimKey("keyA", "", ""); !errors.Is(err, ErrTaken) {
		t.Fatalf("old client on owned key: %v", err)
	}
	if err := r.ClaimKey("keyX", idB, "pubA"); err == nil {
		t.Fatal("device registering someone else's ID accepted")
	}
	if err := r.ClaimKey("keyOld", "", ""); err != nil {
		t.Fatalf("old client on free key: %v", err)
	}
	r.AllowLegacy = false
	if err := r.ClaimKey("keyOld2", "", ""); !errors.Is(err, ErrLegacy) {
		t.Fatalf("legacy off: %v", err)
	}

	// Survives a restart.
	r2, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if got, _ := r2.RequestID("pubA", ""); got != id {
		t.Fatalf("after reload %q", got)
	}
	if err := r2.ClaimKey("keyA", idB, "pubB"); !errors.Is(err, ErrTaken) {
		t.Fatalf("after reload, key owner lost: %v", err)
	}

	// Release lets a reinstalled computer (new key) take the ID back.
	if err := r2.Release(id); err != nil {
		t.Fatal(err)
	}
	if got, _ := r2.RequestID("pubA2", id); got != id {
		t.Fatalf("released ID not reusable: %q", got)
	}
	if err := r2.ClaimKey("keyA", id, "pubA2"); err != nil {
		t.Fatalf("released key not reusable: %v", err)
	}
	if len(r2.List()) != 3 {
		t.Fatalf("list %d", len(r2.List()))
	}
}
