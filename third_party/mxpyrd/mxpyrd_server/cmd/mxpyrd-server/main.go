// Command mxpyrd-server is the public server for mxpyrd (墨雪飘影远程).
//
// One binary, three roles, chosen in mxpyrd-server.conf ([server] role):
//
//   - all   (default) ID + signalling + relay in one process. With no
//     config file it behaves exactly like the old mxpyrd-relay, plus it
//     hands out device IDs to v1.22+ clients.
//   - id    ID + signalling only, like RustDesk's hbbs. Sessions that need
//     relaying are sent to the least loaded node in [relay] nodes.
//   - relay relay node only, like hbbr. Verifies tickets signed with the
//     [relay] secret shared with the ID server.
//
// Every role answers STUN on UDP of the same port. Session contents stay
// end-to-end encrypted by the clients; the server never sees passwords.
package main

import (
	"context"
	"crypto/rand"
	"crypto/tls"
	"encoding/hex"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"mxpyrd/internal/balance"
	"mxpyrd/internal/conf"
	"mxpyrd/internal/registry"
	"mxpyrd/internal/transport"
	"mxpyrd/internal/web"
)

var version = "dev"

func defaultConfigPath() string {
	if fileExists("mxpyrd-server.conf") {
		return "mxpyrd-server.conf"
	}
	if exe, err := os.Executable(); err == nil {
		p := filepath.Join(filepath.Dir(exe), "mxpyrd-server.conf")
		if fileExists(p) {
			return p
		}
	}
	return ""
}

func fileExists(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}

func main() {
	configPath := flag.String("config", "", "配置文件，默认当前目录或程序目录下的 mxpyrd-server.conf（没有则用默认值）")
	// Flags of the old mxpyrd-relay; when given they override the file.
	listen := flag.String("listen", "", "TCP 监听地址，默认 :9528")
	stunAddr := flag.String("stun", "", "UDP STUN 监听地址，默认与 -listen 同端口；off 关闭")
	certFile := flag.String("tls-cert", "", "TLS 证书（PEM，含完整链）")
	keyFile := flag.String("tls-key", "", "TLS 私钥（PEM）")
	maxRelays := flag.Int("max-relays", -1, "同时中转的会话上限，0 为不限")
	pairTimeout := flag.Duration("pair-timeout", 0, "等待被控端响应连接请求的时间")
	quiet := flag.Bool("quiet", false, "不输出连接日志")
	role := flag.String("role", "", "角色：all / id / relay / web")
	showVersion := flag.Bool("version", false, "显示版本")
	exportWeb := flag.String("export-web", "", "把网页控制的页面文件导出到这个目录后退出（网页放到别处时用，改其中 gateway.js 的网关地址）")
	listIDs := flag.Bool("ids", false, "列出已分配的 ID 后退出")
	releaseID := flag.String("release", "", "释放一个 ID 后退出（重装系统后让该电脑重新用原 ID）；请先停止服务")
	checkNodes := flag.Bool("check", false, "检查配置和各中继节点后退出")
	genSecret := flag.Bool("gen-secret", false, "生成一个随机 secret 后退出")
	flag.Parse()
	if *exportWeb != "" {
		files, err := web.Export(*exportWeb)
		if err != nil {
			fmt.Fprintln(os.Stderr, "导出网页失败:", err)
			os.Exit(1)
		}
		for _, f := range files {
			fmt.Println(f)
		}
		fmt.Println("已导出。把这些文件放到任意 HTTPS 网站，改 gateway.js 里的网关地址，并在网关 [web] allow_origins 里写上该网站地址。")
		os.Exit(0)
	}

	if *showVersion {
		fmt.Println("mxpyrd-server", version)
		return
	}
	if *genSecret {
		b := make([]byte, 24)
		_, _ = rand.Read(b)
		fmt.Println(hex.EncodeToString(b))
		return
	}

	path, must := *configPath, *configPath != ""
	if path == "" {
		path = defaultConfigPath()
	}
	cfg, err := conf.Load(path, must)
	if err != nil {
		fmt.Fprintln(os.Stderr, "配置错误：", err)
		os.Exit(2)
	}
	flag.Visit(func(f *flag.Flag) {
		switch f.Name {
		case "listen":
			cfg.Listen = *listen
		case "stun":
			cfg.STUN = *stunAddr
		case "tls-cert":
			cfg.TLSCert = *certFile
		case "tls-key":
			cfg.TLSKey = *keyFile
		case "max-relays":
			cfg.MaxSessions = *maxRelays
		case "pair-timeout":
			cfg.PairTimeout = *pairTimeout
		case "quiet":
			cfg.Quiet = *quiet
		case "role":
			cfg.Role = conf.Role(strings.ToLower(*role))
		}
	})
	if err := cfg.Validate(); err != nil {
		fmt.Fprintln(os.Stderr, "配置错误：", err)
		os.Exit(2)
	}

	if *listIDs || *releaseID != "" {
		reg, err := registry.Open(cfg.DataFile)
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		if *releaseID != "" {
			id := strings.Join(strings.Fields(*releaseID), "")
			if err := reg.Release(id); err != nil {
				fmt.Fprintln(os.Stderr, err)
				os.Exit(1)
			}
			fmt.Printf("已释放 ID %s\n", id)
			return
		}
		fmt.Printf("%-11s %-19s %-19s %s\n", "ID", "首次分配", "最近上线", "设备公钥")
		for _, e := range reg.List() {
			fmt.Printf("%-11s %-19s %-19s %s\n", e.ID, e.Created.Local().Format("2006-01-02 15:04:05"), e.Seen.Local().Format("2006-01-02 15:04:05"), e.Pub[:16]+"…")
		}
		return
	}

	var out io.Writer = os.Stdout
	if cfg.LogFile != "" {
		lf, err := os.OpenFile(cfg.LogFile, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
		if err != nil {
			fmt.Fprintln(os.Stderr, "打开日志文件失败：", err)
			os.Exit(1)
		}
		out = io.MultiWriter(os.Stdout, lf)
	}
	logger := log.New(out, "", log.LstdFlags)

	srv := &transport.Server{MaxRelays: cfg.MaxSessions, PairTimeout: cfg.PairTimeout}
	if cfg.AccessKey != "" {
		srv.AccessKey = []byte(cfg.AccessKey)
		srv.AllowNoAccessKey = cfg.AllowNoAccessKey
	}
	if !cfg.Quiet {
		srv.Logf = logger.Printf
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	var reg *registry.Registry
	var bal *balance.Balancer
	switch cfg.Role {
	case conf.RoleWeb:
		// gateway only: no ID database, no relay
	case conf.RoleRelay:
		srv.RelayOnly = true
		srv.RelaySecret = []byte(cfg.Secret)
	default:
		reg, err = registry.Open(cfg.DataFile)
		if err != nil {
			logger.Fatalf("打开 ID 数据库失败：%v", err)
		}
		reg.AllowLegacy = cfg.AllowLegacy
		srv.Registry = reg
		if len(cfg.Nodes) > 0 {
			bal = balance.New(cfg.Nodes)
			bal.Interval = cfg.CheckInterval
			bal.InsecureTLS = cfg.InsecureTLS
			bal.Logf = logger.Printf
			bal.SelfFallback = cfg.Self != "false"
			if cfg.RelayHere() {
				bal.SelfLoad = func() (int, int) { return srv.Relays(), cfg.MaxSessions }
			}
			srv.Balancer = bal
			srv.RelaySecret = []byte(cfg.Secret)
		} else if cfg.Secret != "" {
			srv.RelaySecret = []byte(cfg.Secret)
		}
	}

	if *checkNodes {
		here := "不做"
		if cfg.RelayHere() {
			here = "也做"
		}
		fmt.Printf("配置：%s\n角色：%s，监听 %s，本机%s中转\n", orDefault(path, "（无，使用默认值）"), cfg.Role, cfg.Listen, here)
		if bal != nil {
			bal.CheckAll(ctx)
			for _, st := range bal.Snapshot() {
				if st.Up {
					fmt.Printf("  中继 %-28s 正常，%d/%s 会话\n", st.Addr, st.N, capOf(st.Max))
				} else {
					fmt.Printf("  中继 %-28s 不可用：%s\n", st.Addr, st.Err)
				}
			}
		}
		return
	}

	if cfg.Role == conf.RoleWeb {
		logger.Printf("mxpyrd-server %s role=web (browser gateway only, config %s)", version, orDefault(path, "none"))
		gw := newWeb(cfg, "", logger)
		logger.Fatalf("[web]: %v", gw.ListenAndServe())
	}

	ln, err := net.Listen("tcp", cfg.Listen)
	if err != nil {
		logger.Fatalf("listen %s: %v", cfg.Listen, err)
	}
	scheme := "tcp"
	if cfg.TLSCert != "" {
		cert, err := tls.LoadX509KeyPair(cfg.TLSCert, cfg.TLSKey)
		if err != nil {
			logger.Fatalf("load TLS certificate: %v", err)
		}
		ln = tls.NewListener(ln, &tls.Config{Certificates: []tls.Certificate{cert}, MinVersion: tls.VersionTLS12})
		scheme = "tls"
	}
	if cfg.STUN != "off" {
		addr := cfg.STUN
		if addr == "" {
			addr = cfg.Listen
		}
		pc, err := net.ListenPacket("udp", addr)
		if err != nil {
			logger.Fatalf("listen STUN udp %s: %v", addr, err)
		}
		logger.Printf("STUN on udp %s", pc.LocalAddr())
		go func() {
			if err := transport.ServeSTUN(pc); err != nil {
				logger.Printf("STUN stopped: %v", err)
			}
		}()
	}

	logger.Printf("mxpyrd-server %s role=%s listening on %s://%s (config %s)", version, cfg.Role, scheme, ln.Addr(), orDefault(path, "none"))
	switch {
	case cfg.AccessKey == "":
		logger.Printf("access key: off (anyone who knows this address can use it)")
	case cfg.AllowNoAccessKey:
		logger.Printf("access key: on, clients without a key still allowed (allow_no_key = true)")
	default:
		logger.Printf("access key: on, clients without the key are refused")
	}
	if bal != nil {
		logger.Printf("relay nodes: %s; relay here: %v", strings.Join(cfg.Nodes, ", "), cfg.RelayHere())
		go bal.Run(ctx)
	}
	if reg != nil {
		logger.Printf("ID database %s (%d IDs), old clients allowed: %v", cfg.DataFile, len(reg.List()), cfg.AllowLegacy)
		go func() {
			t := time.NewTicker(time.Minute)
			defer t.Stop()
			for {
				select {
				case <-ctx.Done():
					return
				case <-t.C:
					if err := reg.Flush(); err != nil {
						logger.Printf("save ID database: %v", err)
					}
				}
			}
		}()
	}
	if cfg.WebEnable {
		startWeb(cfg, scheme, logger)
	}
	go func() {
		ch := make(chan os.Signal, 1)
		signal.Notify(ch, os.Interrupt, syscall.SIGTERM)
		<-ch
		logger.Printf("shutting down")
		if reg != nil {
			_ = reg.Flush()
		}
		_ = ln.Close()
		os.Exit(0)
	}()
	if err := srv.Serve(ln); err != nil {
		logger.Fatalf("serve: %v", err)
	}
}

func orDefault(s, d string) string {
	if s == "" {
		return d
	}
	return s
}

func capOf(max int) string {
	if max <= 0 {
		return "不限"
	}
	return fmt.Sprint(max)
}

// startWeb runs the browser controller ([web]) beside the ID service.
func startWeb(cfg conf.Config, scheme string, logger *log.Logger) {
	gw := newWeb(cfg, scheme, logger)
	go func() {
		if err := gw.ListenAndServe(); err != nil {
			logger.Fatalf("[web]: %v", err)
		}
	}()
}

// newWeb builds the gateway. With [web] server empty it reaches hosts through
// this very process, as a desktop viewer would; otherwise through that server.
func newWeb(cfg conf.Config, scheme string, logger *log.Logger) *web.Gateway {
	server, key, insecure := cfg.WebServer, cfg.WebAccessKey, cfg.WebInsecureTLS
	if server == "" && cfg.Role != conf.RoleWeb {
		_, port, err := net.SplitHostPort(cfg.Listen)
		if err != nil {
			logger.Fatalf("[web]: cannot read port of listen %q: %v", cfg.Listen, err)
		}
		server = net.JoinHostPort("127.0.0.1", port)
		if scheme == "tls" {
			server = "tls://" + server
		}
		if key == "" {
			key = cfg.AccessKey
		}
		insecure = true // our own listener on loopback
	}
	if server != "" {
		logger.Printf("web: hosts are reached through %s", server)
	}
	if cfg.WebUserServer {
		logger.Printf("web: pages may use their own server (user_server = true)")
	}
	dir := filepath.Dir(cfg.DataFile)
	return web.New(web.Options{
		Listen:       cfg.WebListen,
		CertFile:     cfg.WebTLSCert,
		KeyFile:      cfg.WebTLSKey,
		CertDir:      dir,
		Server:       server,
		InsecureTLS:  insecure,
		AccessKey:    key,
		UserServer:   cfg.WebUserServer,
		UserInsecure: cfg.WebInsecureTLS,
		Token:        cfg.WebToken,
		AllowLAN:     cfg.WebAllowLAN,
		P2P:          cfg.WebP2P,
		STUN:         cfg.WebSTUN,
		P2PTimeout:   cfg.WebP2PTimeout,
		AllowOrigins: cfg.WebOrigins,
		NoPage:       !cfg.WebPage,
		MaxSessions:  cfg.WebMaxSessions,
		Version:      version,
		Logf:         logger.Printf,
	})
}
