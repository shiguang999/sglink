// Package e2e runs an ID server, two relay nodes and real mxpyrd clients
// (the transport package the desktop app uses) on loopback.
package e2e

import (
	"context"
	"fmt"
	"io"
	"net"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"mxpyrd/internal/balance"
	"mxpyrd/internal/registry"
	"mxpyrd/internal/transport"
)

const secret = "0123456789abcdef0123456789abcdef"

func serve(t *testing.T, s *transport.Server) string {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	pc, err := net.ListenPacket("udp", ln.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	go func() { _ = s.Serve(ln) }()
	go func() { _ = transport.ServeSTUN(pc) }()
	t.Cleanup(func() { _ = ln.Close(); _ = pc.Close() })
	return ln.Addr().String()
}

func cfg(server, room string) transport.Config {
	return transport.Config{Mode: transport.ModeRelay, Server: server, Room: room, Token: "pairing-token-0123456789"}
}

func TestIDServerWithTwoRelays(t *testing.T) {
	r1 := &transport.Server{RelayOnly: true, RelaySecret: []byte(secret)}
	r2 := &transport.Server{RelayOnly: true, RelaySecret: []byte(secret)}
	a1, a2 := serve(t, r1), serve(t, r2)

	reg, err := registry.Open(filepath.Join(t.TempDir(), "ids.json"))
	if err != nil {
		t.Fatal(err)
	}
	bal := balance.New([]string{a1, a2})
	bal.Logf = t.Logf
	bal.CheckAll(context.Background())
	idSrv := &transport.Server{Registry: reg, Balancer: bal, RelaySecret: []byte(secret), Logf: t.Logf}
	idAddr := serve(t, idSrv)

	// A host without an ID gets one from the server.
	h := cfg(idAddr, "")
	h.Room = "pending" // Validate wants something; the server replaces it
	h.DeviceKey = transport.NewDeviceKey()
	var assigned string
	h.OnID = func(id string) { assigned = id }
	ln, err := transport.Listen(h, t.Logf)
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	if len(assigned) != 9 {
		t.Fatalf("assigned %q", assigned)
	}
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			go func(c net.Conn) { defer c.Close(); _, _ = io.Copy(c, c) }(c)
		}
	}()

	// Four sessions at once: the balancer spreads them over both relays.
	var conns []*transport.Conn
	used := map[string]int{}
	for i := 0; i < 4; i++ {
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		c, err := transport.Dial(ctx, cfg(idAddr, assigned), t.Logf)
		cancel()
		if err != nil {
			t.Fatalf("session %d: %v", i, err)
		}
		conns = append(conns, c)
		msg := fmt.Sprintf("hello %d", i)
		_, _ = c.Write([]byte(msg))
		buf := make([]byte, len(msg))
		_ = c.SetReadDeadline(time.Now().Add(5 * time.Second))
		if _, err := io.ReadFull(c, buf); err != nil || string(buf) != msg {
			t.Fatalf("echo %d: %q %v", i, buf, err)
		}
		switch {
		case strings.Contains(c.RemoteAddr().String(), a1):
			used[a1]++
		case strings.Contains(c.RemoteAddr().String(), a2):
			used[a2]++
		default:
			t.Fatalf("session %d not on a relay node: %s", i, c.RemoteAddr())
		}
	}
	if used[a1] != 2 || used[a2] != 2 {
		t.Fatalf("sessions not balanced: %v", used)
	}
	if r1.Relays()+r2.Relays() != 4 || idSrv.Relays() != 0 {
		t.Fatalf("relay counts r1=%d r2=%d id=%d", r1.Relays(), r2.Relays(), idSrv.Relays())
	}
	for _, c := range conns {
		_ = c.Close()
	}

}
