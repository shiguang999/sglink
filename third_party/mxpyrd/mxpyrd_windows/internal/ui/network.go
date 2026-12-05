//go:build windows

package ui

import (
	"crypto/ed25519"
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"strings"
	"sync"
	"time"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/transport"
)

// networkSettings is the public-network part of the configuration, edited in
// the settings dialog. Both ends of a session must use the same server and
// pairing token.
type networkSettings struct {
	mode   transport.Mode
	server string
	room   string // this computer's ID when it is the host
	peer   string // the last ID connected to as the viewer
	token  string
	key    string // [network] server_key: the server's access key (v1.26)
	stun   string
	nics   nicSettings // [network] p2p_*, file only
}

var networkModes = []transport.Mode{transport.ModeAuto, transport.ModeLAN, transport.ModeP2P, transport.ModeRelay}

func networkModeMenuLabel(m transport.Mode) string {
	switch m {
	case transport.ModeAuto:
		return "自动（推荐）：局域网直连 + 公网 P2P，不通自动中转"
	case transport.ModeP2P:
		return "局域网 + 公网仅 P2P 穿透"
	case transport.ModeRelay:
		return "局域网 + 公网仅服务器中转"
	}
	return "仅局域网（不连服务器）"
}

// publicEnabled reports whether the host should also go online on the
// public server, which is what gives this computer an ID.
func (a *App) publicEnabled() bool {
	return a.net.mode.Public() && a.net.server != ""
}

// applyNetworkConfig loads [network] from the INI file, then lets the
// command line override it. A missing ID is generated (9 digits) and saved,
// so every computer with a server configured has one.
func (a *App) applyNetworkConfig(opts Options) {
	str := func(key string) string {
		v, _ := a.fileCfg.str("network", key)
		return strings.TrimSpace(v)
	}
	a.net = networkSettings{server: str("server"), room: str("room"), peer: str("peer"), token: str("token"), key: str("server_key"), stun: str("stun")}
	a.net.nics = readNICSettings(str)
	modeText := str("mode")
	if opts.Network != "" {
		modeText = opts.Network
	}
	if opts.Server != "" {
		a.net.server = opts.Server
	}
	if opts.Room != "" {
		a.net.room = opts.Room
	}
	if opts.Token != "" {
		a.net.token = opts.Token
	}
	if opts.STUN != "" {
		a.net.stun = opts.STUN
	}
	mode, err := transport.ParseMode(modeText)
	if err != nil {
		a.logf("配置错误：%v，改用自动", err)
		mode = transport.ModeAuto
	}
	a.net.mode = mode
	a.ensureRoom()
	if mode.Public() {
		var cfg transport.Config
		a.net.nics.apply(&cfg)
		used, skipped := transport.NICSummary(cfg)
		if len(skipped) > 0 {
			a.logf("P2P 网卡：使用 %s；跳过虚拟网卡 %s", joinOrNone(used), strings.Join(skipped, "、"))
		}
	}
}

func joinOrNone(s []string) string {
	if len(s) == 0 {
		return "（无）"
	}
	return strings.Join(s, "、")
}

// deviceKey loads this computer's identity for the ID server from
// [network] device_key, creating and saving one the first time. The key only
// proves to mxpy_rd_server that an ID belongs to this computer; it has nothing
// to do with the access password. nil when it cannot be saved.
func deviceKey(f *iniFile, logf func(string, ...interface{})) ed25519.PrivateKey {
	if f == nil {
		return nil
	}
	if v, _ := f.str("network", "device_key"); strings.TrimSpace(v) != "" {
		if k, err := transport.ParseDeviceKey(v); err == nil {
			return k
		}
		logf("配置里的 device_key 无效，重新生成（服务器可能会分配新 ID）")
	}
	if f.path == "" {
		return nil
	}
	k := transport.NewDeviceKey()
	if err := f.set("network", "device_key", transport.DeviceKeyHex(k)); err != nil {
		logf("保存设备密钥失败：%v", err)
		return nil
	}
	return k
}

// onServerID saves an ID the server assigned and shows it.
func (a *App) onServerID(id string) {
	a.mw.Synchronize(func() {
		a.net.room = id
		if a.fileCfg != nil && a.fileCfg.path != "" {
			if err := a.fileCfg.set("network", "room", id); err != nil {
				a.logf("保存本机 ID 失败：%v", err)
			}
		}
		a.logf("本机 ID 已更新为服务器分配的 %s", hostnet.FormatID(id))
		a.refreshHostView()
	})
}

// ensureRoom gives the computer a random 9 digit ID when a server is set
// but no ID is, and saves it.
func (a *App) ensureRoom() {
	if a.net.room != "" || a.net.server == "" {
		return
	}
	a.net.room = hostnet.NewID()
	if a.fileCfg != nil && a.fileCfg.path != "" {
		if err := a.fileCfg.set("network", "room", a.net.room); err != nil {
			a.logf("保存本机 ID 失败：%v", err)
		}
	}
	a.logf("已生成本机 ID：%s", hostnet.FormatID(a.net.room))
}

// saveNetwork writes the network settings back to the INI file. The token
// is stored in plain text, like the fixed password option.
func (a *App) saveNetwork() {
	if a.fileCfg == nil || a.fileCfg.path == "" {
		return
	}
	for _, kv := range [][2]string{
		{"mode", string(a.net.mode)},
		{"server", a.net.server},
		{"room", a.net.room},
		{"peer", a.net.peer},
		{"token", a.net.token},
		{"server_key", a.net.key},
		{"stun", a.net.stun},
	} {
		if err := a.fileCfg.set("network", kv[0], kv[1]); err != nil {
			a.logf("保存网络设置失败：%v", err)
			return
		}
	}
}

// transportConfig validates the settings for hosting under this computer's ID.
func (a *App) transportConfig() (transport.Config, error) {
	cfg, err := a.transportConfigFor(a.net.room)
	if err == nil {
		cfg.DeviceKey = deviceKey(a.fileCfg, a.logf)
		cfg.OnID = a.onServerID
	}
	return cfg, err
}

// transportConfigFor validates the shared settings with room as the ID: the
// local ID when hosting, the peer's ID when connecting.
func (a *App) transportConfigFor(room string) (transport.Config, error) {
	return buildTransportConfig(a.net, room)
}

func buildTransportConfig(n networkSettings, room string) (transport.Config, error) {
	cfg := transport.Config{
		Mode:      n.mode,
		Server:    n.server,
		Room:      room,
		Token:     n.token,
		AccessKey: n.key,
	}
	for _, s := range strings.FieldsFunc(n.stun, func(r rune) bool { return r == ',' || r == ';' || r == ' ' }) {
		cfg.STUN = append(cfg.STUN, s)
	}
	n.nics.apply(&cfg)
	if err := cfg.Validate(); err != nil {
		return cfg, err
	}
	return cfg, nil
}

func randomToken() string {
	b := make([]byte, 24)
	if _, err := rand.Read(b); err != nil {
		return randomPassword(32)
	}
	return hex.EncodeToString(b)
}

// describeRemote turns a transport address ("p2p/1.2.3.4:5", "relay/srv")
// into the text shown in the host status line.
func describeRemote(addr string) string {
	switch {
	case strings.HasPrefix(addr, "p2p/"):
		return fmt.Sprintf("%s（P2P 直连）", strings.TrimPrefix(addr, "p2p/"))
	case addr == "p2p":
		return "P2P 直连"
	case strings.HasPrefix(addr, "relay"):
		return "服务器中转的对方"
	}
	return addr
}

// routeMemo remembers how each peer was last reached over the public network
// (v1.27): a file window opened while (or shortly after) a remote desktop
// session to the same peer had to fall back to the relay goes straight to
// the relay instead of waiting for P2P again.
var routeMemo struct {
	sync.Mutex
	m map[string]routeNote
}

type routeNote struct {
	path string // "p2p" or "relay"
	at   time.Time
}

// routeMemoTTL: how long a remembered route is trusted.
const routeMemoTTL = 10 * time.Minute

func noteRoute(peer, path string) {
	if peer == "" {
		return
	}
	routeMemo.Lock()
	if routeMemo.m == nil {
		routeMemo.m = map[string]routeNote{}
	}
	routeMemo.m[peer] = routeNote{path: path, at: time.Now()}
	routeMemo.Unlock()
}

// recentRelay reports whether peer was reached through the relay within
// routeMemoTTL.
func recentRelay(peer string) bool {
	routeMemo.Lock()
	defer routeMemo.Unlock()
	n, ok := routeMemo.m[peer]
	return ok && n.path != "p2p" && time.Since(n.at) < routeMemoTTL
}

func pathLabel(path string) string {
	if path == "p2p" {
		return "P2P"
	}
	return "中转"
}
