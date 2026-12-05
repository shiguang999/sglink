// Package registry is the ID server's device database: which device (an
// Ed25519 public key) owns which 9 digit ID, and which room key each owner
// has registered. It is kept in one JSON file, rewritten atomically on every
// change; that is plenty for tens of thousands of devices.
//
// The server never sees access passwords or pairing tokens: a room key is
// sha256(ID, token) computed by the clients.
package registry

import (
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"math/big"
	"os"
	"path/filepath"
	"sort"
	"sync"
	"time"
)

// Device is one bound ID.
type Device struct {
	Pub     string    `json:"pub"`
	Created time.Time `json:"created"`
	Seen    time.Time `json:"seen"`
}

type fileData struct {
	IDs  map[string]*Device `json:"ids"`  // ID -> device
	Keys map[string]string  `json:"keys"` // room key -> owner public key
}

// Registry implements transport.Registry.
type Registry struct {
	// AllowLegacy lets clients without a device key (mxpyrd before v1.22)
	// register room keys nobody owns.
	AllowLegacy bool

	path  string
	mu    sync.Mutex
	data  fileData
	byPub map[string]string // public key -> ID
	dirty bool
	now   func() time.Time
}

// ErrTaken is returned when a room key belongs to another device.
var ErrTaken = errors.New("该 ID 已被另一台设备占用（如重装过系统，请让管理员在服务器上释放该 ID）")

// ErrLegacy is returned to old clients when AllowLegacy is off.
var ErrLegacy = errors.New("服务器要求客户端 v1.22.0 或更新版本")

// Open loads (or creates) the database at path. path "" keeps it in memory.
func Open(path string) (*Registry, error) {
	r := &Registry{path: path, AllowLegacy: true, now: time.Now, byPub: map[string]string{}}
	r.data = fileData{IDs: map[string]*Device{}, Keys: map[string]string{}}
	if path != "" {
		b, err := os.ReadFile(path)
		switch {
		case err == nil:
			if err := json.Unmarshal(b, &r.data); err != nil {
				return nil, fmt.Errorf("读取 %s 失败：%w", path, err)
			}
			if r.data.IDs == nil {
				r.data.IDs = map[string]*Device{}
			}
			if r.data.Keys == nil {
				r.data.Keys = map[string]string{}
			}
		case os.IsNotExist(err):
			if err := r.saveLocked(); err != nil {
				return nil, fmt.Errorf("无法创建 %s：%w", path, err)
			}
		default:
			return nil, err
		}
	}
	for id, d := range r.data.IDs {
		r.byPub[d.Pub] = id
	}
	return r, nil
}

// validID accepts the 9 digit IDs the clients show (no leading 0).
func validID(s string) bool {
	if len(s) != 9 || s[0] == '0' {
		return false
	}
	for _, c := range s {
		if c < '0' || c > '9' {
			return false
		}
	}
	return true
}

func newID() string {
	n, _ := rand.Int(rand.Reader, big.NewInt(900000000))
	return fmt.Sprint(100000000 + n.Int64())
}

// RequestID returns pub's ID: its existing one, else want when free and
// well formed, else a new random one.
func (r *Registry) RequestID(pub, want string) (string, error) {
	if pub == "" {
		return "", errors.New("缺少设备公钥")
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	now := r.now()
	if id, ok := r.byPub[pub]; ok {
		r.data.IDs[id].Seen = now
		r.dirty = true
		return id, nil
	}
	id := ""
	if validID(want) {
		if _, taken := r.data.IDs[want]; !taken {
			id = want
		}
	}
	for i := 0; id == "" && i < 100; i++ {
		if c := newID(); r.data.IDs[c] == nil {
			id = c
		}
	}
	if id == "" {
		return "", errors.New("无法分配 ID")
	}
	r.data.IDs[id] = &Device{Pub: pub, Created: now, Seen: now}
	r.byPub[pub] = id
	return id, r.saveLocked()
}

// ClaimKey guards a host registration of room key (see transport.Registry).
func (r *Registry) ClaimKey(key, room, pub string) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if owner, ok := r.data.Keys[key]; ok && owner != pub {
		if pub == "" {
			return ErrTaken
		}
		// The owner may have been released by the admin and the key left
		// behind; a key whose owner holds no ID any more is free.
		if _, alive := r.byPub[owner]; alive {
			return ErrTaken
		}
	}
	if pub == "" {
		if !r.AllowLegacy {
			return ErrLegacy
		}
		if d, ok := r.data.IDs[room]; ok && room != "" && d != nil {
			// An old client cannot prove it owns a bound ID. It can only
			// reach this point with a different token (another key); still
			// refuse, so a bound ID is never shown under two hosts.
			return ErrTaken
		}
		return nil
	}
	id, ok := r.byPub[pub]
	if !ok {
		return errors.New("设备尚未申请 ID")
	}
	if room != "" && room != id {
		return fmt.Errorf("该设备的 ID 是 %s，不是 %s", id, room)
	}
	r.data.IDs[id].Seen = r.now()
	if r.data.Keys[key] != pub {
		r.data.Keys[key] = pub
		return r.saveLocked()
	}
	r.dirty = true // "seen" only: written by Flush
	return nil
}

// Release frees id so a reinstalled computer can take it again. Its room
// keys are dropped with it.
func (r *Registry) Release(id string) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	d, ok := r.data.IDs[id]
	if !ok {
		return fmt.Errorf("ID %s 不存在", id)
	}
	delete(r.data.IDs, id)
	delete(r.byPub, d.Pub)
	for k, p := range r.data.Keys {
		if p == d.Pub {
			delete(r.data.Keys, k)
		}
	}
	r.dirty = true
	return r.saveLocked()
}

// Entry is one row of List.
type Entry struct {
	ID string
	Device
}

// List returns every bound ID, newest first.
func (r *Registry) List() []Entry {
	r.mu.Lock()
	defer r.mu.Unlock()
	out := make([]Entry, 0, len(r.data.IDs))
	for id, d := range r.data.IDs {
		out = append(out, Entry{ID: id, Device: *d})
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Created.After(out[j].Created) })
	return out
}

// Flush writes pending "last seen" updates.
func (r *Registry) Flush() error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if !r.dirty {
		return nil
	}
	return r.saveLocked()
}

func (r *Registry) saveLocked() error {
	r.dirty = false
	if r.path == "" {
		return nil
	}
	b, err := json.MarshalIndent(r.data, "", " ")
	if err != nil {
		return err
	}
	if dir := filepath.Dir(r.path); dir != "" {
		_ = os.MkdirAll(dir, 0o755)
	}
	tmp := r.path + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, r.path)
}
