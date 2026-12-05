//go:build windows

package ui

import (
	"encoding/base64"
	"encoding/json"
	"net"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"mxpyrd/internal/hostnet"
	"mxpyrd/internal/platform"
)

// Recent connections / address book (v1.18, like RustDesk's recent
// sessions): every peer this computer connected to, with an optional note
// and, when "记住密码" was ticked, the password encrypted with Windows DPAPI
// (only this Windows user on this computer can decrypt it). Kept in
// %LOCALAPPDATA%\mxpy_rd\recent.json, separate from the ini file so the
// ini can be copied to other computers without carrying passwords.

const maxRecent = 50

type recentEntry struct {
	Peer  string    `json:"peer"`           // what goes into the peer field: digits of an ID, or an IP[:port]
	Name  string    `json:"name,omitempty"` // the user's note
	Last  time.Time `json:"last"`
	Count int       `json:"count"`
	Pwd   string    `json:"pwd,omitempty"` // base64 of the DPAPI blob
}

type recentStore struct {
	mu    sync.Mutex
	path  string
	items []recentEntry
	// What the file looked like when last read or written, to notice
	// another running instance changing it (v1.20).
	modTime time.Time
	size    int64
}

func recentPath() string {
	dir, err := configDir()
	if err != nil {
		return ""
	}
	return filepath.Join(dir, "recent.json")
}

func loadRecent(path string) *recentStore {
	s := &recentStore{path: path}
	if path == "" {
		return s
	}
	s.readLocked()
	return s
}

// readLocked (re)reads the file.
func (s *recentStore) readLocked() {
	fi, err := os.Stat(s.path)
	if err != nil {
		return
	}
	data, err := os.ReadFile(s.path)
	if err != nil {
		return
	}
	var items []recentEntry
	if json.Unmarshal(data, &items) != nil {
		return
	}
	s.items = items
	s.modTime, s.size = fi.ModTime(), fi.Size()
	s.sortLocked()
}

// changedOnDiskLocked reports whether the file differs from what this
// instance last read or wrote.
func (s *recentStore) changedOnDiskLocked() bool {
	if s.path == "" {
		return false
	}
	fi, err := os.Stat(s.path)
	if err != nil {
		return false
	}
	return !fi.ModTime().Equal(s.modTime) || fi.Size() != s.size
}

// reloadIfChanged rereads the file when another instance changed it and
// reports whether it did.
func (s *recentStore) reloadIfChanged() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.changedOnDiskLocked() {
		return false
	}
	s.readLocked()
	return true
}

// syncLocked picks up another instance's changes before this one writes,
// so its entries are not overwritten with an old copy.
func (s *recentStore) syncLocked() {
	if s.changedOnDiskLocked() {
		s.readLocked()
	}
}

// recentKey normalises what the user typed: IDs lose their spaces, an IP
// keeps its port only when it is not the default.
func recentKey(text, defaultPort string) string {
	text = strings.TrimSpace(text)
	p, err := hostnet.ParsePeer(text, defaultPort)
	if err != nil {
		return ""
	}
	if !p.LAN {
		return p.ID
	}
	host, port, err := net.SplitHostPort(p.Addr)
	if err != nil {
		return text
	}
	if port == "" || port == defaultPort {
		return host
	}
	return p.Addr
}

// display is how a peer is shown: IDs grouped in threes.
func (e recentEntry) display() string {
	if isAllDigits(e.Peer) {
		return hostnet.FormatID(e.Peer)
	}
	return e.Peer
}

func isAllDigits(s string) bool {
	if s == "" {
		return false
	}
	for _, r := range s {
		if r < '0' || r > '9' {
			return false
		}
	}
	return true
}

func (s *recentStore) sortLocked() {
	sort.SliceStable(s.items, func(i, j int) bool { return s.items[i].Last.After(s.items[j].Last) })
	if len(s.items) > maxRecent {
		s.items = s.items[:maxRecent]
	}
}

func (s *recentStore) saveLocked() error {
	if s.path == "" {
		return nil
	}
	data, err := json.MarshalIndent(s.items, "", "  ")
	if err != nil {
		return err
	}
	tmp := s.path + ".tmp"
	if err := os.WriteFile(tmp, data, 0o600); err != nil {
		return err
	}
	if err := os.Rename(tmp, s.path); err != nil {
		return err
	}
	if fi, err := os.Stat(s.path); err == nil {
		s.modTime, s.size = fi.ModTime(), fi.Size()
	}
	return nil
}

func (s *recentStore) list() []recentEntry {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]recentEntry(nil), s.items...)
}

func (s *recentStore) find(peer string) int {
	for i := range s.items {
		if s.items[i].Peer == peer {
			return i
		}
	}
	return -1
}

// touch records a successful connection. remember=true stores pwd
// (encrypted), false forgets a stored one.
func (s *recentStore) touch(peer, pwd string, remember bool) error {
	if peer == "" {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.syncLocked()
	i := s.find(peer)
	if i < 0 {
		s.items = append(s.items, recentEntry{Peer: peer})
		i = len(s.items) - 1
	}
	e := &s.items[i]
	e.Last = time.Now()
	e.Count++
	switch {
	case remember && pwd != "":
		if blob, err := platform.ProtectData([]byte(pwd)); err == nil {
			e.Pwd = base64.StdEncoding.EncodeToString(blob)
		}
	case !remember:
		e.Pwd = ""
	}
	s.sortLocked()
	return s.saveLocked()
}

// touchLast moves peer's last-connection time to now (a connection that
// just ended) without counting a new connection or touching the password.
func (s *recentStore) touchLast(peer string, now time.Time) error {
	if peer == "" {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.syncLocked()
	i := s.find(peer)
	if i < 0 {
		return nil
	}
	s.items[i].Last = now
	s.sortLocked()
	return s.saveLocked()
}

// password returns the remembered password of peer.
func (s *recentStore) password(peer string) (string, bool) {
	s.mu.Lock()
	i := s.find(peer)
	var enc string
	if i >= 0 {
		enc = s.items[i].Pwd
	}
	s.mu.Unlock()
	if enc == "" {
		return "", false
	}
	blob, err := base64.StdEncoding.DecodeString(enc)
	if err != nil {
		return "", false
	}
	pwd, err := platform.UnprotectData(blob)
	if err != nil {
		return "", false
	}
	return string(pwd), true
}

func (s *recentStore) rename(peer, name string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.syncLocked()
	if i := s.find(peer); i >= 0 {
		s.items[i].Name = strings.TrimSpace(name)
		return s.saveLocked()
	}
	return nil
}

func (s *recentStore) forgetPassword(peer string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.syncLocked()
	if i := s.find(peer); i >= 0 {
		s.items[i].Pwd = ""
		return s.saveLocked()
	}
	return nil
}

func (s *recentStore) remove(peer string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.syncLocked()
	if i := s.find(peer); i >= 0 {
		s.items = append(s.items[:i], s.items[i+1:]...)
		return s.saveLocked()
	}
	return nil
}

// ago is a short "how long ago" for the list.
func ago(t time.Time, now time.Time) string {
	if t.IsZero() {
		return ""
	}
	d := now.Sub(t)
	switch {
	case d < time.Minute:
		return "刚刚"
	case d < time.Hour:
		return strconv.Itoa(int(d.Minutes())) + " 分钟前"
	case d < 24*time.Hour && t.Day() == now.Day():
		return "今天 " + t.Format("15:04")
	case d < 48*time.Hour && t.Day() == now.Add(-24*time.Hour).Day():
		return "昨天 " + t.Format("15:04")
	case t.Year() == now.Year():
		return t.Format("1月2日 15:04")
	default:
		return t.Format("2006-01-02")
	}
}
