//go:build windows

package service

import (
	"os"
	"testing"
)

func TestParseOwnerPID(t *testing.T) {
	cases := map[string]uint32{
		`"C:\Program Files\lan\lan.exe" -temp-service -owner-pid 4242 -settings "C:\ProgramData\mxpy_rd\tmpsvc\s_1.dat"`: 4242,
		`C:\lan.exe -temp-service --owner-pid=77`: 77,
		`C:\lan.exe -service -config C:\x.ini`:    0,
	}
	for cmd, want := range cases {
		if got := ParseOwnerPID(cmd); got != want {
			t.Errorf("ParseOwnerPID(%q) = %d, want %d", cmd, got, want)
		}
	}
}

func TestProcessAlive(t *testing.T) {
	if !ProcessAlive(uint32(os.Getpid())) {
		t.Fatal("own process reported dead")
	}
	if ProcessAlive(0) {
		t.Fatal("pid 0 reported alive")
	}
}

func TestTempSettingsPath(t *testing.T) {
	dir := tempSettingsDir()
	if !isTempSettingsPath(dir + `\s_abc.dat`) {
		t.Fatal("protected path rejected")
	}
	if isTempSettingsPath(`C:\Users\x\AppData\Local\mxpy_rd\s_abc.dat`) || isTempSettingsPath(dir+`\other.dat`) {
		t.Fatal("foreign path accepted")
	}
}

func TestQueryTempNotInstalled(t *testing.T) {
	if st := QueryTemp(); st.Running {
		t.Fatalf("temporary service reported running: %+v", st)
	}
	if err := StopTemp(); err != nil {
		t.Logf("StopTemp without service: %v", err)
	}
}
