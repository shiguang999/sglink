package balance

import (
	"context"
	"errors"
	"testing"
)

func fake(b *Balancer, loads map[string][2]int, down map[string]bool) {
	b.probe = func(_ context.Context, addr string) (int, int, error) {
		if down[addr] {
			return 0, 0, errors.New("down")
		}
		l := loads[addr]
		return l[0], l[1], nil
	}
}

func TestPickLeastLoaded(t *testing.T) {
	b := New([]string{"a:1", "b:1"})
	fake(b, map[string][2]int{"a:1": {50, 100}, "b:1": {10, 100}}, nil)
	b.CheckAll(context.Background())
	for i := 0; i < 20; i++ {
		if addr, self, ok := b.Pick("s"); !ok || self || addr != "b:1" {
			t.Fatalf("got %q %v %v", addr, self, ok)
		}
	}
	// Optimistic counting spreads a burst once b catches up.
	for i := 0; i < 45; i++ {
		b.Done("b:1")
	}
	seen := map[string]bool{}
	for i := 0; i < 50; i++ {
		addr, _, _ := b.Pick("s")
		seen[addr] = true
		b.Done(addr)
	}
	if !seen["a:1"] || !seen["b:1"] {
		t.Fatalf("burst not spread: %v", seen)
	}
}

func TestFullAndDown(t *testing.T) {
	b := New([]string{"a:1", "b:1"})
	down := map[string]bool{}
	fake(b, map[string][2]int{"a:1": {100, 100}, "b:1": {1, 0}}, down)
	b.CheckAll(context.Background())
	if addr, _, _ := b.Pick("s"); addr != "b:1" {
		t.Fatalf("full node picked: %q", addr)
	}
	// One miss keeps the node, two take it out.
	down["b:1"] = true
	b.CheckAll(context.Background())
	if addr, _, _ := b.Pick("s"); addr != "b:1" {
		t.Fatal("node dropped after one miss")
	}
	b.CheckAll(context.Background())
	if _, _, ok := b.Pick("s"); ok {
		t.Fatal("full + down should refuse (a is up but full)")
	}
	// Everything down: fall back to self only when allowed.
	down["a:1"] = true
	b.CheckAll(context.Background())
	b.CheckAll(context.Background())
	if _, _, ok := b.Pick("s"); ok {
		t.Fatal("no fallback configured")
	}
	b.SelfFallback = true
	if _, self, ok := b.Pick("s"); !ok || !self {
		t.Fatal("fallback to self expected")
	}
}

func TestSelfAsCandidate(t *testing.T) {
	b := New([]string{"a:1"})
	fake(b, map[string][2]int{"a:1": {90, 100}}, nil)
	b.SelfLoad = func() (int, int) { return 0, 100 }
	b.CheckAll(context.Background())
	if _, self, ok := b.Pick("s"); !ok || !self {
		t.Fatal("idle self should win")
	}
}
