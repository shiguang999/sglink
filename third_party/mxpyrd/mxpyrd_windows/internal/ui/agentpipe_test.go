//go:build windows

package ui

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"testing"
	"time"

	"golang.org/x/sys/windows"

	"mxpyrd/internal/session"
)

func TestAgentPipeEvents(t *testing.T) {
	sid := currentUserSID()
	if sid == "" {
		t.Skip("no user SID")
	}
	base := fmt.Sprintf(`\\.\pipe\mxpyrd-panel-test-%d`, os.Getpid())
	p := startAgentPipe(base, sid, t.Logf)
	if p == nil {
		t.Fatal("pipe not started")
	}
	go p.serve(base+"-ev", windows.PIPE_ACCESS_OUTBOUND, p.serveEvents)

	var ev *os.File
	var err error
	for i := 0; i < 50; i++ {
		if ev, err = openPipe(base+"-ev", windows.GENERIC_READ); err == nil {
			break
		}
		time.Sleep(50 * time.Millisecond)
	}
	if err != nil {
		t.Fatalf("open: %v", err)
	}
	defer ev.Close()
	sc := bufio.NewScanner(ev)
	read := func() agentState {
		t.Helper()
		if !sc.Scan() {
			t.Fatalf("scan: %v", sc.Err())
		}
		var st agentState
		if err := json.Unmarshal(sc.Bytes(), &st); err != nil {
			t.Fatal(err)
		}
		return st
	}
	if st := read(); st.On {
		t.Fatalf("initial state on: %+v", st)
	}
	p.onViewer(session.ViewerInfo{ID: "503 465 471", Name: "phone"}, "p2p/1.2.3.4:5", true)
	st := read()
	if !st.On || st.Remote != "p2p/1.2.3.4:5" || st.Viewer.Name != "phone" {
		t.Fatalf("connected state: %+v", st)
	}
	p.onPrivacy(true, true)
	if st := read(); !st.Privacy || !st.PrivacyBlock || !st.On {
		t.Fatalf("privacy state: %+v", st)
	}
	p.onViewer(session.ViewerInfo{}, "p2p/1.2.3.4:5", false)
	if st := read(); st.On {
		t.Fatalf("disconnected state: %+v", st)
	}
}
