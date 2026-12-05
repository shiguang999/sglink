// Package balance picks the relay node for each session. It polls every node
// with a status request, skips nodes that do not answer or are full, and
// sends the session to the least loaded one.
package balance

import (
	"context"
	"math/rand"
	"strconv"
	"sync"
	"time"

	"mxpyrd/internal/transport"
)

// Self is the pseudo address of the ID server relaying a session itself.
const Self = "self"

type node struct {
	addr    string
	up      bool
	fails   int
	n, max  int
	checked time.Time
	err     string
}

// Balancer implements transport.Balancer.
type Balancer struct {
	// SelfLoad reports this process's own relayed sessions and cap; nil
	// when it must not relay sessions itself.
	SelfLoad func() (n, max int)
	// SelfFallback relays here when every node is down (but never when they
	// are only full), so a dead relay farm does not stop all sessions.
	SelfFallback bool
	Interval     time.Duration
	InsecureTLS  bool
	Logf         func(format string, args ...interface{})

	mu    sync.Mutex
	nodes []*node
	probe func(ctx context.Context, addr string) (n, max int, err error)
}

// New makes a balancer for addrs ("host:port" or "tls://host:port").
func New(addrs []string) *Balancer {
	b := &Balancer{Interval: 5 * time.Second}
	for _, a := range addrs {
		b.nodes = append(b.nodes, &node{addr: a})
	}
	b.probe = func(ctx context.Context, addr string) (int, int, error) {
		st, err := transport.ProbeRelay(ctx, addr, b.InsecureTLS)
		return st.N, st.Max, err
	}
	return b
}

func (b *Balancer) logf(format string, args ...interface{}) {
	if b.Logf != nil {
		b.Logf(format, args...)
	}
}

// Run polls the nodes until ctx ends. It checks once before returning the
// first time is not required: nodes start as down and come up on the first
// successful poll, which Run does immediately.
func (b *Balancer) Run(ctx context.Context) {
	t := time.NewTicker(b.Interval)
	defer t.Stop()
	for {
		b.CheckAll(ctx)
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
	}
}

// CheckAll polls every node once, in parallel.
func (b *Balancer) CheckAll(ctx context.Context) {
	b.mu.Lock()
	nodes := append([]*node(nil), b.nodes...)
	b.mu.Unlock()
	var wg sync.WaitGroup
	for _, nd := range nodes {
		wg.Add(1)
		go func(nd *node) {
			defer wg.Done()
			n, max, err := b.probe(ctx, nd.addr)
			b.mu.Lock()
			defer b.mu.Unlock()
			nd.checked = time.Now()
			if err != nil {
				nd.fails++
				nd.err = err.Error()
				// Two misses in a row: stop sending sessions there.
				if nd.up && nd.fails >= 2 {
					nd.up = false
					b.logf("relay %s down: %v", nd.addr, err)
				}
				return
			}
			if !nd.up {
				b.logf("relay %s up (%d/%s sessions)", nd.addr, n, capText(max))
			}
			nd.up, nd.fails, nd.n, nd.max, nd.err = true, 0, n, max, ""
		}(nd)
	}
	wg.Wait()
}

func capText(max int) string {
	if max <= 0 {
		return "∞"
	}
	return strconv.Itoa(max)
}

// load is how full a node is; unlimited nodes count against 1000 sessions.
func load(n, max int) float64 {
	if max > 0 {
		return float64(n) / float64(max)
	}
	return float64(n) / 1000
}

// Pick implements transport.Balancer.
func (b *Balancer) Pick(sid string) (string, bool, bool) {
	b.mu.Lock()
	defer b.mu.Unlock()
	type cand struct {
		addr string
		load float64
	}
	var cands []cand
	anyUp := false
	for _, nd := range b.nodes {
		if !nd.up {
			continue
		}
		anyUp = true
		if nd.max > 0 && nd.n >= nd.max {
			continue
		}
		cands = append(cands, cand{nd.addr, load(nd.n, nd.max)})
	}
	if b.SelfLoad != nil {
		if n, max := b.SelfLoad(); max <= 0 || n < max {
			cands = append(cands, cand{Self, load(n, max)})
		}
	}
	if len(cands) == 0 {
		if !anyUp && b.SelfFallback {
			b.logf("no relay node is up, relaying session here")
			return "", true, true
		}
		return "", false, false
	}
	// Least loaded wins; ties (within 5%) are broken at random. Done counts
	// each session right away, so a burst does not all land on the node
	// that just reported idle.
	best := cands[0].load
	for _, c := range cands[1:] {
		if c.load < best {
			best = c.load
		}
	}
	var near []string
	for _, c := range cands {
		if c.load <= best*1.05 {
			near = append(near, c.addr)
		}
	}
	addr := near[rand.Intn(len(near))]
	if addr == Self {
		return "", true, true
	}
	return addr, false, true
}

// Done counts a session sent to addr until the next poll corrects it.
func (b *Balancer) Done(addr string) {
	b.mu.Lock()
	defer b.mu.Unlock()
	for _, nd := range b.nodes {
		if nd.addr == addr {
			nd.n++
		}
	}
}

// Status is one node's state for logs and the status command.
type Status struct {
	Addr    string
	Up      bool
	N, Max  int
	Checked time.Time
	Err     string
}

// Snapshot returns every node's state.
func (b *Balancer) Snapshot() []Status {
	b.mu.Lock()
	defer b.mu.Unlock()
	out := make([]Status, 0, len(b.nodes))
	for _, nd := range b.nodes {
		out = append(out, Status{nd.addr, nd.up, nd.n, nd.max, nd.checked, nd.err})
	}
	return out
}
