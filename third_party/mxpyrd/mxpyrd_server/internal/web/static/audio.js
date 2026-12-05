// Remote sound: the host sends 20 ms Opus frames (48 kHz stereo), each with
// a 3-byte header [flags][seq u16]; flag 1 marks the first frame after
// silence. Decoded with WebCodecs and scheduled on an AudioContext with a
// small lead so network jitter does not cut the sound.

const LEAD = 0.08;   // seconds queued ahead of the clock after a restart
const MAXLAG = 0.35; // drop and restart when the queue grows past this

export class RemoteAudio {
  constructor() {
    this.ok = typeof AudioDecoder === 'function' && typeof AudioContext === 'function';
    this.ctx = null;
    this.dec = null;
    this.next = 0;
    this.gain = null;
    this.stats = { pkts: 0, frames: 0, errs: 0, resumes: 0, last: '', played: 0, dropped: 0, perrs: 0, plast: '', peak: 0 };
    if (!this.ok) return;
    // Created inside the click that starts the connection, so the browser
    // lets it play.
    this.ctx = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
    this.gain = this.ctx.createGain();
    this.gain.connect(this.ctx.destination);
    this.ctx.resume().catch(() => {});
  }

  supported() { return this.ok; }

  // blocked: the browser has not allowed the AudioContext to run yet.
  blocked() { return !!(this.ctx && this.ctx.state !== 'running'); }

  // resume after a user gesture; true when it is (now) running.
  resume() {
    if (!this.ctx) return false;
    if (this.ctx.state !== 'running') this.ctx.resume().catch(() => {});
    this.stats.resumes++;
    return this.ctx.state === 'running';
  }

  ensureDecoder() {
    if (this.dec && this.dec.state === 'configured') return true;
    try {
      this.dec = new AudioDecoder({ output: d => { this.stats.frames++; this.play(d); }, error: e => { this.stats.errs++; this.stats.last = String(e && e.message || e); this.dec = null; } });
      this.dec.configure({ codec: 'opus', sampleRate: 48000, numberOfChannels: 2 });
      return true;
    } catch {
      this.dec = null;
      this.ok = false;
      return false;
    }
  }

  push(p) {
    if (!this.ok || p.length <= 3) return;
    this.stats.pkts++;
    if (this.ctx.state === 'suspended') this.ctx.resume().catch(() => {});
    if (p[0] & 1) this.next = 0; // new talkspurt: restart the schedule
    if (!this.ensureDecoder()) return;
    const seq = (p[1] << 8) | p[2];
    try {
      this.dec.decode(new EncodedAudioChunk({ type: 'key', timestamp: seq * 20000, data: p.subarray(3) }));
    } catch {}
  }

  play(d) {
    try {
      const n = d.numberOfFrames, ch = Math.max(1, d.numberOfChannels);
      const buf = this.ctx.createBuffer(2, n, d.sampleRate || 48000);
      // f32-planar is the one conversion every browser must support; asking
      // for interleaved 'f32' fails on some (Chrome may hand out s16 / f32
      // planar), which silently dropped every frame.
      for (let c = 0; c < 2; c++) {
        const tmp = new Float32Array(n);
        d.copyTo(tmp, { planeIndex: Math.min(c, ch - 1), format: 'f32-planar' });
        buf.copyToChannel(tmp, c);
        if (c === 0) { let m = 0; for (let i = 0; i < n; i += 16) { const v = Math.abs(tmp[i]); if (v > m) m = v; } if (m > this.stats.peak) this.stats.peak = m; }
      }
      const now = this.ctx.currentTime;
      if (this.next > now + MAXLAG) { this.stats.dropped++; return; }
      if (this.next < now) this.next = now + LEAD;
      const src = this.ctx.createBufferSource();
      src.buffer = buf;
      src.connect(this.gain);
      src.start(this.next);
      this.next += buf.duration;
      this.stats.played++;
    } catch (e) {
      this.stats.perrs++;
      this.stats.plast = String(e && e.message || e);
    }
    finally { d.close(); }
  }

  setMuted(m) { if (this.gain) this.gain.gain.value = m ? 0 : 1; }

  close() {
    try { if (this.dec) this.dec.close(); } catch {}
    try { if (this.ctx) this.ctx.close(); } catch {}
    this.dec = null; this.ctx = null; this.ok = false;
  }
}
