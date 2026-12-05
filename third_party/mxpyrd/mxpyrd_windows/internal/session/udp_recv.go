package session

import (
	"sync"
	"time"
)

// Viewer side reassembly of video datagrams.

const (
	// udpReorderWait is how long a complete frame waits for an older one
	// that is still missing before the older one is given up.
	udpReorderWait = 40 * time.Millisecond
	// udpFrameTimeout gives up a frame when no shard of it arrived for this
	// long (v1.25: counted from its newest shard, so a big frame paced over
	// more than this time is not given up while it is still arriving).
	// udpFrameMaxAge bounds a frame's whole life.
	udpFrameTimeout = 150 * time.Millisecond
	udpFrameMaxAge  = time.Second
	// udpSentGrace gives up frames the host announced (MsgUDPSent) when not
	// a single shard of them arrived within this time.
	udpSentGrace = 150 * time.Millisecond

	// NACK (v1.25). A frame is asked for again once nothing more of it
	// arrived for nackReorder after a newer frame started (or nackIdle
	// without one), at most udpMaxNacks times, nackRetry apart.
	nackReorder  = 3 * time.Millisecond
	nackIdle     = 15 * time.Millisecond
	nackRetryMin = 10 * time.Millisecond
	nackRetryMax = 80 * time.Millisecond
	udpMaxNacks  = 3
	// nackMaxGap: whole missing frames are only asked for when the gap is
	// small; a longer outage waits for the recovery or keyframe instead.
	nackMaxGap = 16
)

type blockAsm struct {
	data, parity int
	shards       [][]byte
	have         int
	done         bool
}

type frameAsm struct {
	frameLen, shard, total, per int
	blocks                      []blockAsm
	doneBlocks                  int
	repaired                    bool
	first                       time.Time
	lastShard                   time.Time
	nackAt                      time.Time // last NACK for this frame
	nacks                       int
	rttDone                     bool
}

// missNack tracks NACKs for a frame of which nothing arrived yet.
type missNack struct {
	at    time.Time
	nacks int
}

type readyFrame struct {
	payload []byte
	at      time.Time
}

// udpEvent hands one frame (or a given-up frame, payload nil) to the decoder.
type udpEvent struct {
	id      uint32
	payload []byte
	gap     bool // frames before this one were lost
}

type udpReassembler struct {
	mu       sync.Mutex
	started  bool
	last     uint32 // newest frame delivered or given up
	asm      map[uint32]*frameAsm
	ready    map[uint32]readyFrame
	sent     uint32 // host's newest frame id (MsgUDPSent)
	sentAt   time.Time
	pendGap  bool
	stats    udpStats
	emit     func(udpEvent)
	nowFunc  func() time.Time
	rsShapes rsCache

	// NACK, enabled when the host accepted udpFlagNACK.
	sendNack func([]nackEntry)
	newest   uint32 // newest frame id seen
	newestAt time.Time
	miss     map[uint32]*missNack
	srtt     time.Duration // NACK -> resent shard, smoothed
}

// enableNack makes the reassembler ask for lost shards through send.
func (r *udpReassembler) enableNack(send func([]nackEntry)) {
	r.mu.Lock()
	r.sendNack = send
	r.miss = make(map[uint32]*missNack)
	r.mu.Unlock()
}

// nackRetry is how long to wait for an answer before asking again.
func (r *udpReassembler) nackRetry() time.Duration {
	d := nackRetryMax / 2
	if r.srtt > 0 {
		d = r.srtt*3/2 + 3*time.Millisecond
	}
	if d < nackRetryMin {
		d = nackRetryMin
	}
	if d > nackRetryMax {
		d = nackRetryMax
	}
	return d
}

// reorderWait is how long a complete newer frame waits for an older one;
// with NACK it leaves room for one resend round trip.
func (r *udpReassembler) reorderWait() time.Duration {
	if r.sendNack == nil {
		return udpReorderWait
	}
	d := r.nackRetry() + nackReorder + 5*time.Millisecond
	if d < udpReorderWait {
		d = udpReorderWait
	}
	return d
}

func newUDPReassembler(emit func(udpEvent)) *udpReassembler {
	return &udpReassembler{
		asm: make(map[uint32]*frameAsm), ready: make(map[uint32]readyFrame),
		emit: emit, nowFunc: time.Now,
	}
}

func newer(a, b uint32) bool { return int32(a-b) > 0 }

// addShard takes one decrypted shard datagram.
func (r *udpReassembler) addShard(plain []byte) {
	h, body, ok := parseShardHeader(plain)
	if !ok {
		return
	}
	now := r.nowFunc()
	r.mu.Lock()
	r.addShardLocked(h, body, plain[0] == udpShardRe, now)
	ents, send := r.nackDue(now)
	r.mu.Unlock()
	if len(ents) > 0 {
		send(ents)
	}
}

func (r *udpReassembler) addShardLocked(h shardHeader, body []byte, re bool, now time.Time) {
	r.stats.Shards++
	if re {
		r.stats.Retrans++
	}
	if !r.started {
		r.started = true
		r.last = h.frameID - 1
		r.pendGap = true // the stream may start mid-GOP
		r.newest, r.newestAt = h.frameID, now
	}
	if newer(h.frameID, r.newest) {
		r.newest, r.newestAt = h.frameID, now
	}
	if !newer(h.frameID, r.last) {
		return
	}
	if _, done := r.ready[h.frameID]; done {
		return
	}
	fa := r.asm[h.frameID]
	if fa == nil {
		total, per, ok := layoutFor(int(h.frameLen), len(body), int(h.blocks))
		if !ok {
			return
		}
		fa = &frameAsm{frameLen: int(h.frameLen), shard: len(body), total: total, per: per,
			blocks: make([]blockAsm, h.blocks), first: now}
		if m := r.miss[h.frameID]; m != nil {
			fa.nackAt, fa.nacks = m.at, m.nacks
			delete(r.miss, h.frameID)
		}
		r.asm[h.frameID] = fa
	}
	fa.lastShard = now
	if re && !fa.nackAt.IsZero() && !fa.rttDone {
		fa.rttDone = true
		s := now.Sub(fa.nackAt)
		if r.srtt == 0 {
			r.srtt = s
		} else {
			r.srtt = r.srtt*7/8 + s/8
		}
	}
	if fa.frameLen != int(h.frameLen) || fa.shard != len(body) || len(fa.blocks) != int(h.blocks) {
		return
	}
	b := &fa.blocks[h.block]
	if b.shards == nil {
		if int(h.data) != blockData(fa.total, fa.per, int(h.block)) {
			return
		}
		b.data, b.parity = int(h.data), int(h.parity)
		b.shards = make([][]byte, b.data+b.parity)
	}
	if b.done || b.data != int(h.data) || b.parity != int(h.parity) || b.shards[h.index] != nil {
		r.flush(now)
		return
	}
	s := make([]byte, len(body))
	copy(s, body)
	b.shards[h.index] = s
	b.have++
	if b.have >= b.data {
		missing := !allData(b)
		if r.finishBlock(b) {
			if missing {
				fa.repaired = true
			}
			b.done = true
			fa.doneBlocks++
		}
	}
	if fa.doneBlocks == len(fa.blocks) {
		out := make([]byte, 0, fa.total*fa.shard)
		for i := range fa.blocks {
			for j := 0; j < fa.blocks[i].data; j++ {
				out = append(out, fa.blocks[i].shards[j]...)
			}
		}
		if fa.repaired {
			r.stats.Repaired++
		}
		if fa.nacks > 0 {
			r.stats.NackSaved++
		}
		delete(r.asm, h.frameID)
		r.ready[h.frameID] = readyFrame{payload: out[:fa.frameLen], at: now}
	}
	r.flush(now)
}

func allData(b *blockAsm) bool {
	for i := 0; i < b.data; i++ {
		if b.shards[i] == nil {
			return false
		}
	}
	return true
}

// finishBlock restores missing data shards from parity when needed.
func (r *udpReassembler) finishBlock(b *blockAsm) bool {
	if allData(b) {
		return true
	}
	enc, err := r.rsShapes.get(b.data, b.parity)
	if err != nil {
		return false
	}
	if err := enc.ReconstructData(b.shards); err != nil {
		return false
	}
	return true
}

// noteSent records the host's newest frame id (MsgUDPSent).
func (r *udpReassembler) noteSent(id uint32) {
	now := r.nowFunc()
	r.mu.Lock()
	defer r.mu.Unlock()
	if !r.started {
		return
	}
	if newer(id, r.sent) || r.sentAt.IsZero() {
		r.sent, r.sentAt = id, now
	}
	r.flush(now)
}

// tick gives up frames that waited too long and sends due NACKs.
func (r *udpReassembler) tick() {
	now := r.nowFunc()
	r.mu.Lock()
	r.flush(now)
	ents, send := r.nackDue(now)
	r.mu.Unlock()
	if len(ents) > 0 {
		send(ents)
	}
}

// nackDue collects the blocks and frames to ask for again. Called with r.mu
// held; the caller sends the result after unlocking.
func (r *udpReassembler) nackDue(now time.Time) ([]nackEntry, func([]nackEntry)) {
	if r.sendNack == nil || !r.started {
		return nil, nil
	}
	retry := r.nackRetry()
	var out []nackEntry
	// Each further request waits twice as long, so a short burst of loss
	// (Wi-Fi, a router queue) does not swallow every retry.
	due := func(nacks int, at time.Time) bool {
		return nacks < udpMaxNacks && (nacks == 0 || now.Sub(at) >= retry<<(nacks-1))
	}
	for id, fa := range r.asm {
		if !newer(id, r.last) || r.frameStale(fa, now) {
			continue
		}
		quiet := now.Sub(fa.lastShard)
		if !((newer(r.newest, id) && quiet >= nackReorder && now.Sub(r.newestAt) >= nackReorder) || quiet >= nackIdle) {
			continue
		}
		if !due(fa.nacks, fa.nackAt) {
			continue
		}
		before := len(out)
		for bi := range fa.blocks {
			b := &fa.blocks[bi]
			if b.done {
				continue
			}
			e := nackEntry{frame: id, block: uint8(bi)}
			if b.shards != nil {
				e.have = make([]byte, (len(b.shards)+7)/8)
				for i, s := range b.shards {
					if s != nil {
						e.have[i/8] |= 1 << (i % 8)
					}
				}
			}
			out = append(out, e)
		}
		if len(out) > before {
			fa.nacks++
			fa.nackAt = now
		}
	}
	// Frames of which nothing arrived: ids between the last delivered and
	// the newest seen (or announced by MsgUDPSent).
	top, topAt := r.newest, r.newestAt
	if !r.sentAt.IsZero() && newer(r.sent, top) {
		top, topAt = r.sent, r.sentAt
	}
	if gap := top - r.last; gap > 1 && gap <= nackMaxGap && now.Sub(topAt) >= nackReorder {
		for id := r.last + 1; newer(top, id); id++ {
			if _, ok := r.asm[id]; ok {
				continue
			}
			if _, ok := r.ready[id]; ok {
				continue
			}
			m := r.miss[id]
			if m == nil {
				m = &missNack{}
				r.miss[id] = m
			}
			if !due(m.nacks, m.at) {
				continue
			}
			m.nacks++
			m.at = now
			out = append(out, nackEntry{frame: id, block: nackWhole})
		}
	}
	for id := range r.miss {
		if !newer(id, r.last) {
			delete(r.miss, id)
		}
	}
	if len(out) > udpNackMax {
		out = out[:udpNackMax]
	}
	r.stats.Nacks += uint32(len(out))
	return out, r.sendNack
}

// flush delivers frames in order and gives up the oldest missing one when
// it is clearly not coming. Called with r.mu held.
func (r *udpReassembler) flush(now time.Time) {
	for r.started {
		next := r.last + 1
		if f, ok := r.ready[next]; ok {
			delete(r.ready, next)
			r.last = next
			r.stats.Delivered++
			r.emit(udpEvent{id: next, payload: f.payload, gap: r.pendGap})
			r.pendGap = false
			continue
		}
		if !r.late(next, now) {
			break
		}
		delete(r.asm, next)
		r.last = next
		r.stats.Lost++
		r.pendGap = true
		// Tell the decoder now when nothing newer is waiting, so the host
		// gets the acknowledgement (and the keyframe request) at once.
		if !r.anyNewer(next) {
			r.emit(udpEvent{id: next, gap: true})
			r.pendGap = false
		}
	}
	// Forget partial frames that can no longer matter.
	for id, fa := range r.asm {
		if !newer(id, r.last) || now.Sub(fa.first) > udpFrameMaxAge {
			delete(r.asm, id)
		}
	}
}

func (r *udpReassembler) anyNewer(id uint32) bool {
	for k := range r.ready {
		if newer(k, id) {
			return true
		}
	}
	for k := range r.asm {
		if newer(k, id) {
			return true
		}
	}
	return false
}

// frameStale: nothing of fa arrived for udpFrameTimeout, or it is too old.
func (r *udpReassembler) frameStale(fa *frameAsm, now time.Time) bool {
	return now.Sub(fa.lastShard) >= udpFrameTimeout || now.Sub(fa.first) >= udpFrameMaxAge
}

// late reports whether frame id should be given up.
func (r *udpReassembler) late(id uint32, now time.Time) bool {
	if fa, ok := r.asm[id]; ok {
		if r.frameStale(fa, now) {
			return true
		}
	}
	for k, f := range r.ready {
		if newer(k, id) && now.Sub(f.at) >= r.reorderWait() {
			return true
		}
	}
	for k, fa := range r.asm {
		if newer(k, id) && r.frameStale(fa, now) {
			return true
		}
	}
	if !r.sentAt.IsZero() && !newer(id, r.sent) {
		if _, partial := r.asm[id]; !partial && now.Sub(r.sentAt) >= udpSentGrace {
			return true
		}
	}
	return false
}

func (r *udpReassembler) snapshot() udpStats {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.stats
}
