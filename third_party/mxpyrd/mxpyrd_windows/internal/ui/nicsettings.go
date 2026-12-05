package ui

import (
	"strconv"
	"strings"
	"time"

	"mxpyrd/internal/transport"
)

// nicSettings are the [network] p2p_* keys (v1.22.2): which network
// adapters the P2P agent offers as candidates.
type nicSettings struct {
	allowVirtual bool
	use, skip    string
	// timeout is [network] p2p_timeout in seconds (0: default 12).
	timeout time.Duration
}

func readNICSettings(str func(string) string) nicSettings {
	n := nicSettings{use: str("p2p_use_nics"), skip: str("p2p_skip_nics")}
	switch strings.ToLower(str("p2p_skip_virtual")) {
	case "no", "false", "0", "off", "否":
		n.allowVirtual = true
	}
	if v, err := strconv.ParseFloat(strings.TrimSpace(strings.TrimSuffix(strings.ToLower(str("p2p_timeout")), "s")), 64); err == nil && v > 0 {
		n.timeout = time.Duration(v * float64(time.Second))
	}
	return n
}

func (n nicSettings) apply(cfg *transport.Config) {
	cfg.AllowVirtualNICs = n.allowVirtual
	cfg.P2PTimeout = n.timeout
	if n.use != "" {
		cfg.UseNICs = []string{n.use}
	}
	if n.skip != "" {
		cfg.SkipNICs = []string{n.skip}
	}
}
