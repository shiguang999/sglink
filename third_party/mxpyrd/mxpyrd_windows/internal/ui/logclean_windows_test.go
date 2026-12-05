//go:build windows

package ui

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestCleanLogs(t *testing.T) {
	dir := t.TempDir()
	write := func(name string, size int, age time.Duration) {
		p := filepath.Join(dir, name)
		if err := os.WriteFile(p, make([]byte, size), 0o644); err != nil {
			t.Fatal(err)
		}
		mt := time.Now().Add(-age)
		_ = os.Chtimes(p, mt, mt)
	}
	day := 24 * time.Hour
	write("mxpy_rd_20261101.log", 10, 20*day)
	write("agent_20261101.log", 10, 20*day)
	write("mxpy_rd_stacks_x.txt", 10, 20*day)
	write("notes.txt", 10, 20*day) // not ours
	write("mxpy_rd_20261125.log", 1<<20, 2*day)
	write("mxpy_rd_20261126.log", 1<<20, 1*day)
	write("mxpy_rd_20261127.log", 1<<20, 0)
	n := cleanLogs(dir, 7, 2, "mxpy_rd_20261127.log")
	if n != 4 {
		t.Fatalf("removed %d", n)
	}
	for _, name := range []string{"notes.txt", "mxpy_rd_20261126.log", "mxpy_rd_20261127.log"} {
		if _, err := os.Stat(filepath.Join(dir, name)); err != nil {
			t.Fatalf("%s gone", name)
		}
	}
	if _, err := os.Stat(filepath.Join(dir, "mxpy_rd_20261125.log")); err == nil {
		t.Fatal("oldest file kept over the size limit")
	}
}
