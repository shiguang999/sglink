use std::{
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use piulink_wire::{gamepad, keyboard, pointer};
use socket2::{Domain, Protocol, Socket, Type};

use crate::{
    audio::AudioReceiver,
    platform,
    control::{ControlStream, IncomingControl},
    live_bitrate::{LiveBitrate, VideoRateSample},
    net_utils::{
        STAGE_AUDIO_STREAM_INIT, STAGE_AUDIO_STREAM_START, STAGE_CONTROL_STREAM_INIT,
        STAGE_CONTROL_STREAM_START, STAGE_INPUT_STREAM_INIT, STAGE_INPUT_STREAM_START,
        STAGE_NAME_RESOLUTION, STAGE_PLATFORM_INIT, STAGE_RTSP_HANDSHAKE, STAGE_VIDEO_STREAM_INIT,
        STAGE_VIDEO_STREAM_START,
    },
    receive::{split_for_mediacodec, ReceiveEvent, VideoReceiver, FRAME_TYPE_IDR, FRAME_TYPE_PFRAME},
    rtsp::{negotiate, AndroidRtspRequest, Channel},
};

pub const LI_ERR_UNSUPPORTED: i32 = -5501;

static NETWORK_HANDLE: AtomicU64 = AtomicU64::new(0);
static SESSION_LIFECYCLE: Mutex<()> = Mutex::new(());
static SESSION_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static ACTIVE_SESSION: Mutex<Option<ActiveSession>> = Mutex::new(None);

pub enum SessionCommand {
    Input {
        bytes: Vec<u8>,
        channel: u8,
        reliable: bool,
    },
    PiuLink {
        op: i32,
        value: i32,
    },
    RequestIdr,
}

struct SharedTelemetry {
    rtt_packed: AtomicU64,
    piulink_acks: [AtomicI32; 4],
    video_frames_seen: AtomicU32,
    video_frames_decoded: AtomicU32,
    bitrate_sample: Option<Mutex<Option<VideoRateSample>>>,
    sunshine: bool,
    modern_gen5: bool,
    feature_flags: u32,
    pen_buttons: Mutex<u8>,
    absolute_pointer: Mutex<AbsolutePointer>,
}

enum AbsolutePointerInput {
    Position([i16; 2]),
    Delta([i16; 2]),
}

struct AbsolutePointer([f64; 2]);

impl Default for AbsolutePointer {
    fn default() -> Self {
        Self([0.5; 2])
    }
}

impl AbsolutePointer {
    fn packet(
        &mut self,
        input: AbsolutePointerInput,
        reference: [i16; 2],
    ) -> Option<[u8; 18]> {
        if reference.iter().any(|&dimension| dimension < 2) {
            return None;
        }
        let span = reference.map(|dimension| i32::from(dimension) - 1);
        let position = match input {
            AbsolutePointerInput::Position(position) => position.map(i32::from),
            AbsolutePointerInput::Delta(delta) => [0, 1].map(|axis| {
                let previous = (self.0[axis] * f64::from(span[axis])).round() as i32;
                (previous + i32::from(delta[axis])).clamp(0, span[axis])
            }),
        };
        self.0 = [0, 1].map(|axis| {
            f64::from(position[axis].clamp(0, span[axis])) / f64::from(span[axis])
        });
        let mut packet = [0; 18];
        pointer::pl_pointer_absolute(
            &mut packet,
            position[0],
            position[1],
            i32::from(reference[0]),
            i32::from(reference[1]),
        );
        Some(packet)
    }
}

struct ActiveSession {
    stopped: Arc<AtomicBool>,
    cmd_tx: SyncSender<SessionCommand>,
    telemetry: Arc<SharedTelemetry>,
    control_thread: Option<JoinHandle<()>>,
    video_thread: Option<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
}

pub fn set_network_handle(handle: u64) {
    NETWORK_HANDLE.store(handle, Ordering::Release);
}

pub fn network_handle() -> u64 {
    NETWORK_HANDLE.load(Ordering::Acquire)
}

pub fn interrupt_connection() {
    if let Ok(current) = SESSION_STOP.lock() {
        if let Some(stopped) = current.as_ref() {
            stopped.store(true, Ordering::Release);
        }
    }
}

pub fn stop_connection() {
    interrupt_connection();
    let Ok(_lifecycle) = SESSION_LIFECYCLE.lock() else {
        return;
    };
    interrupt_connection();
    stop_active_session();
    if let Ok(mut current) = SESSION_STOP.lock() {
        *current = None;
    }
}

pub(crate) fn with_idle_lifecycle(register: impl FnOnce() -> bool) -> bool {
    let Ok(_lifecycle) = SESSION_LIFECYCLE.try_lock() else {
        return false;
    };
    if ACTIVE_SESSION.lock().map_or(true, |active| active.is_some()) {
        return false;
    }
    register()
}

fn stop_active_session() {
    let session = ACTIVE_SESSION.lock().ok().and_then(|mut g| g.take());
    if let Some(mut s) = session {
        s.stopped.store(true, Ordering::Release);
        platform::dr_stop();
        platform::ar_stop();
        if let Some(h) = s.video_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = s.audio_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = s.control_thread.take() {
            let _ = h.join();
        }
        platform::dr_cleanup();
        platform::ar_cleanup();
    }
}

pub struct StartParams {
    pub address: String,
    pub app_version: String,
    pub rtsp_session_url: Option<String>,
    pub server_codec_modes: u32,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate_kbps: i32,
    pub packet_size: i32,
    pub streaming_remotely: i32,
    pub audio_configuration: i32,
    pub supported_video_formats: u32,
    pub client_refresh_rate_x100: i32,
    pub ri_aes_key: [u8; 16],
    pub ri_key_id: u32,
    pub video_capabilities: i32,
    pub color_space: i32,
    pub color_range: i32,
}

fn parse_version_quad(version: &str) -> Option<[i32; 4]> {
    let mut parts = version.trim().split('.');
    Some([
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next().and_then(|s| s.parse().ok()).unwrap_or(0),
    ])
}

fn resolve_peer_ip(host: &str) -> io::Result<IpAddr> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    let clean = trimmed.split('%').next().unwrap_or(trimmed);
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return Ok(ip);
    }
    let addr = (clean, 48989u16)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Host resolution returned empty"))?;
    Ok(addr.ip())
}

fn open_media_udp(channel: &Channel, network_handle: u64) -> io::Result<UdpSocket> {
    let domain = if channel.peer.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = crate::bind_socket_to_network(&sock, network_handle);
    let _ = sock.set_recv_buffer_size(1024 * 1024);
    let bind_addr = if channel.peer.is_ipv4() {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        SocketAddr::from(([0u16; 8], 0))
    };
    sock.bind(&bind_addr.into())?;
    sock.connect(&channel.peer.into())?;
    let udp: UdpSocket = sock.into();
    udp.set_read_timeout(Some(Duration::from_millis(25)))?;
    Ok(udp)
}

fn send_media_ping(sock: &UdpSocket, ping: Option<&[u8; 16]>, seq: &mut u32) {
    *seq = seq.wrapping_add(1);
    if let Some(token) = ping {
        let mut pkt = [0u8; 20];
        pkt[..16].copy_from_slice(token);
        pkt[16..].copy_from_slice(&seq.to_be_bytes());
        let _ = sock.send(&pkt);
    } else {
        let _ = sock.send(b"PING");
    }
}

fn monotonic_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn start_connection(params: StartParams) -> i32 {
    start_connection_with_bitrate(params, None)
}

pub(crate) fn start_connection_with_bitrate(params: StartParams, tuning: Option<i32>) -> i32 {
    let Ok(_lifecycle) = SESSION_LIFECYCLE.try_lock() else {
        return -2;
    };
    let stopped = Arc::new(AtomicBool::new(false));
    {
        let Ok(mut current) = SESSION_STOP.lock() else {
            return -2;
        };
        if let Some(previous) = current.replace(Arc::clone(&stopped)) {
            previous.store(true, Ordering::Release);
        }
    }
    stop_active_session();
    let result = start_session(params, tuning, &stopped);
    if result != 0 {
        if let Ok(mut current) = SESSION_STOP.lock() {
            *current = None;
        }
    }
    result
}

fn start_session(mut params: StartParams, tuning: Option<i32>, stopped: &Arc<AtomicBool>) -> i32 {
    if stopped.load(Ordering::Acquire) {
        return -4;
    }
    let net_handle = network_handle();

    if params.height & 1 != 0 {
        params.height &= !1;
    }
    let Some(version) = parse_version_quad(&params.app_version) else {
        platform::cl_stage_starting(STAGE_PLATFORM_INIT);
        platform::cl_stage_failed(STAGE_PLATFORM_INIT, -1);
        return -1;
    };

    // Stage 1: Platform init
    platform::cl_stage_starting(STAGE_PLATFORM_INIT);
    platform::cl_stage_complete(STAGE_PLATFORM_INIT);

    // Stage 2: Name resolution
    platform::cl_stage_starting(STAGE_NAME_RESOLUTION);
    let peer_ip = match resolve_peer_ip(&params.address) {
        Ok(ip) => ip,
        Err(_) => {
            platform::cl_stage_failed(STAGE_NAME_RESOLUTION, -2);
            return -2;
        }
    };
    platform::cl_stage_complete(STAGE_NAME_RESOLUTION);

    let live_bitrate = tuning.filter(|_| version[3] < 0).and_then(|tuning| {
        LiveBitrate::new(params.width, params.height, params.fps, params.bitrate_kbps, tuning)
    });
    if let Some(rate) = live_bitrate.as_ref() {
        params.bitrate_kbps = rate.initial();
        eprintln!("PiuLink live bitrate starting at {} kbps", params.bitrate_kbps);
    }

    // Stage 3: Audio stream init
    platform::cl_stage_starting(STAGE_AUDIO_STREAM_INIT);
    platform::cl_stage_complete(STAGE_AUDIO_STREAM_INIT);

    // Stage 4: RTSP handshake
    platform::cl_stage_starting(STAGE_RTSP_HANDSHAKE);
    let rtsp_req = AndroidRtspRequest {
        peer_ip,
        session_url: params.rtsp_session_url.as_deref(),
        key: &params.ri_aes_key,
        version,
        width: params.width,
        height: params.height,
        fps: params.fps,
        bitrate_kbps: params.bitrate_kbps,
        packet_size: params.packet_size,
        streaming_remotely: params.streaming_remotely,
        audio_configuration: params.audio_configuration,
        supported_video_formats: params.supported_video_formats,
        server_codec_modes: params.server_codec_modes,
        client_refresh_rate_x100: params.client_refresh_rate_x100,
        video_capabilities: params.video_capabilities,
        color_space: params.color_space,
        color_range: params.color_range,
        client_encryption_flags: 0xFFFF_FFFF, // Modern ARM64/x86_64 devices have hardware AES
        network_handle: net_handle,
    };
    let setup = match negotiate(&rtsp_req, stopped) {
        Ok(s) => s,
        Err(error) => {
            eprintln!("Rust client RTSP negotiation failed: {error}");
            let err = if stopped.load(Ordering::Acquire) {
                -4
            } else {
                -400
            };
            platform::cl_stage_failed(STAGE_RTSP_HANDSHAKE, err);
            return err;
        }
    };
    platform::cl_stage_complete(STAGE_RTSP_HANDSHAKE);

    // Stage 5, 6, 7: Control / Video / Input stream init
    for stage in [
        STAGE_CONTROL_STREAM_INIT,
        STAGE_VIDEO_STREAM_INIT,
        STAGE_INPUT_STREAM_INIT,
    ] {
        platform::cl_stage_starting(stage);
        platform::cl_stage_complete(stage);
    }

    let video_sock = match open_media_udp(&setup.video, net_handle) {
        Ok(s) => s,
        Err(_) => {
            platform::cl_stage_starting(STAGE_VIDEO_STREAM_START);
            platform::cl_stage_failed(STAGE_VIDEO_STREAM_START, -600);
            return -600;
        }
    };
    let audio_sock = match open_media_udp(&setup.audio, net_handle) {
        Ok(s) => s,
        Err(_) => {
            platform::cl_stage_starting(STAGE_AUDIO_STREAM_START);
            platform::cl_stage_failed(STAGE_AUDIO_STREAM_START, -700);
            return -700;
        }
    };

    let mut v_ping_seq = 0u32;
    let mut a_ping_seq = 0u32;
    send_media_ping(&video_sock, setup.video.ping.as_ref(), &mut v_ping_seq);
    send_media_ping(&audio_sock, setup.audio.ping.as_ref(), &mut a_ping_seq);

    // Stage 8: Control stream start
    platform::cl_stage_starting(STAGE_CONTROL_STREAM_START);
    let mut control = match ControlStream::connect(
        setup.control,
        setup.control_data,
        &params.ri_aes_key,
        params.ri_key_id,
        version,
        setup.encryption_enabled,
        net_handle,
        stopped,
    ) {
        Ok(c) => c,
        Err(error) => {
            eprintln!("Rust client control connection failed: {error}");
            let err = if stopped.load(Ordering::Acquire) { -4 } else { -500 };
            platform::cl_stage_failed(STAGE_CONTROL_STREAM_START, err);
            return err;
        }
    };
    platform::cl_stage_complete(STAGE_CONTROL_STREAM_START);

    // Stage 9: Video stream start (configure MediaCodec)
    platform::cl_stage_starting(STAGE_VIDEO_STREAM_START);
    let video_key = (setup.encryption_enabled & 2 != 0).then_some(&params.ri_aes_key);
    let Some(mut video_receiver) =
        VideoReceiver::for_codec(video_key, setup.packet_size, version, setup.codec)
    else {
        platform::cl_stage_failed(STAGE_VIDEO_STREAM_START, -601);
        return -601;
    };
    let dr_rc = platform::dr_setup(
        setup.negotiated_video_format,
        params.width,
        params.height,
        params.fps,
    );
    if dr_rc != 0 {
        platform::cl_stage_failed(STAGE_VIDEO_STREAM_START, dr_rc);
        return dr_rc;
    }
    platform::dr_start();
    platform::cl_stage_complete(STAGE_VIDEO_STREAM_START);

    // Stage 10: Audio stream start (configure AudioTrack + Opus decoder)
    platform::cl_stage_starting(STAGE_AUDIO_STREAM_START);
    let audio_key =
        (setup.encryption_enabled & 4 != 0).then_some((&params.ri_aes_key, params.ri_key_id));
    let mut audio_receiver = match AudioReceiver::open(&setup.opus, audio_key) {
        Ok(a) => a,
        Err(_) => {
            platform::dr_stop();
            platform::dr_cleanup();
            platform::cl_stage_failed(STAGE_AUDIO_STREAM_START, -701);
            return -701;
        }
    };
    let ar_rc = platform::ar_init(
        params.audio_configuration,
        setup.opus.sample_rate as i32,
        setup.opus.samples_per_frame as i32,
    );
    if ar_rc != 0 {
        platform::dr_stop();
        platform::dr_cleanup();
        platform::cl_stage_failed(STAGE_AUDIO_STREAM_START, ar_rc);
        return ar_rc;
    }
    platform::ar_start();
    platform::cl_stage_complete(STAGE_AUDIO_STREAM_START);

    // Stage 11: Input stream start
    platform::cl_stage_starting(STAGE_INPUT_STREAM_START);
    platform::cl_stage_complete(STAGE_INPUT_STREAM_START);

    if stopped.load(Ordering::Acquire) {
        platform::dr_stop();
        platform::ar_stop();
        platform::dr_cleanup();
        platform::ar_cleanup();
        return -4;
    }

    let (cmd_tx, cmd_rx) = mpsc::sync_channel::<SessionCommand>(512);
    let telemetry = Arc::new(SharedTelemetry {
        rtt_packed: AtomicU64::new(u64::MAX),
        piulink_acks: [
            AtomicI32::new(-1),
            AtomicI32::new(-1),
            AtomicI32::new(-1),
            AtomicI32::new(-1),
        ],
        video_frames_seen: AtomicU32::new(0),
        video_frames_decoded: AtomicU32::new(0),
        bitrate_sample: live_bitrate.as_ref().map(|_| Mutex::new(None)),
        sunshine: version[3] < 0,
        modern_gen5: version[0] >= 5,
        feature_flags: setup.sunshine_feature_flags,
        pen_buttons: Mutex::new(0),
        absolute_pointer: Mutex::new(AbsolutePointer::default()),
    });
    let terminated_latch = Arc::new(AtomicBool::new(false));

    // Spawn Video Receiver Thread
    let video_stop = Arc::clone(stopped);
    let video_cmd = cmd_tx.clone();
    let video_tel = Arc::clone(&telemetry);
    let video_term = Arc::clone(&terminated_latch);
    let v_ping_token = setup.video.ping;
    let codec = setup.codec;
    let is_hdr_stream = (setup.negotiated_video_format & 0x2200) != 0;
    let video_thread = thread::Builder::new()
        .name("pl-video-rx".into())
        .spawn(move || {
            run_video_loop(
                video_sock,
                v_ping_token,
                v_ping_seq,
                &mut video_receiver,
                codec,
                is_hdr_stream,
                video_stop,
                video_cmd,
                video_tel,
                video_term,
            );
        })
        .expect("spawn pl-video-rx");

    // Spawn Audio Receiver Thread
    let audio_stop = Arc::clone(stopped);
    let a_ping_token = setup.audio.ping;
    let pcm_samples_cap = setup.opus.samples_per_frame * setup.opus.channels;
    let audio_thread = thread::Builder::new()
        .name("pl-audio-rx".into())
        .spawn(move || {
            run_audio_loop(
                audio_sock,
                a_ping_token,
                a_ping_seq,
                &mut audio_receiver,
                pcm_samples_cap,
                audio_stop,
            );
        })
        .expect("spawn pl-audio-rx");

    // Spawn Control & Input Worker Thread
    let ctrl_stop = Arc::clone(stopped);
    let ctrl_tel = Arc::clone(&telemetry);
    let ctrl_term = Arc::clone(&terminated_latch);
    let control_thread = thread::Builder::new()
        .name("pl-control".into())
        .spawn(move || {
            run_control_loop(&mut control, cmd_rx, ctrl_stop, ctrl_tel, ctrl_term, live_bitrate);
        })
        .expect("spawn pl-control");

    if let Ok(mut guard) = ACTIVE_SESSION.lock() {
        *guard = Some(ActiveSession {
            stopped: Arc::clone(stopped),
            cmd_tx,
            telemetry,
            control_thread: Some(control_thread),
            video_thread: Some(video_thread),
            audio_thread: Some(audio_thread),
        });
    }

    if stopped.load(Ordering::Acquire) {
        stop_active_session();
        return -4;
    }
    platform::cl_connection_started();
    0
}

#[allow(clippy::too_many_arguments)]
fn run_video_loop(
    sock: UdpSocket,
    ping_token: Option<[u8; 16]>,
    mut ping_seq: u32,
    receiver: &mut VideoReceiver,
    codec: crate::Codec,
    preserve_hevc_sei: bool,
    stopped: Arc<AtomicBool>,
    cmd_tx: SyncSender<SessionCommand>,
    telemetry: Arc<SharedTelemetry>,
    terminated: Arc<AtomicBool>,
) {
    let Some(mut video_sink) = platform::bridge().and_then(|b| b.open_video_sink()) else {
        return;
    };

    let started = Instant::now();
    let mut last_ping = started;
    let mut last_idr_req = started;
    let mut any_traffic = false;
    let mut first_frame_decoded = false;
    let mut needs_idr = true;
    let mut dgram = [0u8; 4096];
    let mut window_started = started;
    let mut window_bytes = 0u64;
    let mut window_received = 0i32;
    let mut window_lost = 0i32;
    let mut previous_frame: Option<u32> = None;

    while !stopped.load(Ordering::Acquire) {
        if let Some(sample) = &telemetry.bitrate_sample {
            let elapsed = window_started.elapsed();
            if elapsed >= Duration::from_secs(1) {
                if window_received > 0 {
                    if let Ok(mut slot) = sample.lock() {
                        *slot = Some(VideoRateSample {
                            kbps: (window_bytes * 8 / elapsed.as_millis() as u64) as i32,
                            lost: window_lost,
                            frames: window_received + window_lost,
                        });
                    }
                }
                window_started = Instant::now();
                window_bytes = 0;
                window_received = 0;
                window_lost = 0;
            }
        }
        if last_ping.elapsed() >= Duration::from_millis(500) {
            send_media_ping(&sock, ping_token.as_ref(), &mut ping_seq);
            last_ping = Instant::now();
        }
        if needs_idr && last_idr_req.elapsed() >= Duration::from_millis(650) {
            let _ = cmd_tx.try_send(SessionCommand::RequestIdr);
            last_idr_req = Instant::now();
        }

        match sock.recv(&mut dgram) {
            Ok(n) if n > 0 => {
                any_traffic = true;
                let recv_ms = monotonic_millis();
                let ev = receiver.push(&mut dgram[..n]);
                if let Some(seen) = receiver.latest_seen_frame() {
                    telemetry.video_frames_seen.store(seen, Ordering::Relaxed);
                }
                match ev {
                    ReceiveEvent::Frame(unit) => {
                        if telemetry.bitrate_sample.is_some() {
                            if let Some(previous) = previous_frame.replace(unit.number) {
                                let gap = unit.number.wrapping_sub(previous);
                                if (1..=480).contains(&gap) {
                                    window_lost += gap as i32 - 1;
                                }
                            }
                            window_bytes += unit.bytes.len() as u64;
                            window_received += 1;
                        }
                        if unit.keyframe {
                            needs_idr = false;
                        }
                        if needs_idr {
                            continue;
                        }
                        let enqueue_ms = monotonic_millis();
                        let slices = split_for_mediacodec(
                            codec,
                            unit.keyframe,
                            &unit.bytes,
                            preserve_hevc_sei,
                        );
                        let ftype = if unit.keyframe {
                            FRAME_TYPE_IDR
                        } else {
                            FRAME_TYPE_PFRAME
                        };
                        let mut failed_idr = false;
                        for (utype, payload) in slices {
                            let rc = video_sink.submit_decode_unit(
                                &payload,
                                utype,
                                unit.number as i32,
                                ftype,
                                unit.host_latency_100us,
                                recv_ms,
                                enqueue_ms,
                            );
                            if rc != 0 {
                                failed_idr = true;
                                break;
                            }
                        }
                        if failed_idr {
                            needs_idr = true;
                            receiver.require_keyframe();
                            let _ = cmd_tx.try_send(SessionCommand::RequestIdr);
                            last_idr_req = Instant::now();
                        } else {
                            first_frame_decoded = true;
                            telemetry
                                .video_frames_decoded
                                .store(unit.number, Ordering::Release);
                        }
                    }
                    ReceiveEvent::NeedKeyframe => {
                        needs_idr = true;
                        if last_idr_req.elapsed() >= Duration::from_millis(120) {
                            let _ = cmd_tx.try_send(SessionCommand::RequestIdr);
                            last_idr_req = Instant::now();
                        }
                    }
                    ReceiveEvent::Pending | ReceiveEvent::Discarded => {}
                }
            }
            _ => {
                if !first_frame_decoded && started.elapsed() >= Duration::from_secs(12) {
                    if !stopped.load(Ordering::Acquire)
                        && terminated
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        let code = if any_traffic { -101 } else { -100 };
                        platform::cl_connection_terminated_async(code);
                    }
                    return;
                }
            }
        }
    }
}

fn run_audio_loop(
    sock: UdpSocket,
    ping_token: Option<[u8; 16]>,
    mut ping_seq: u32,
    receiver: &mut AudioReceiver,
    default_pcm_len: usize,
    stopped: Arc<AtomicBool>,
) {
    let Some(mut audio_sink) = platform::bridge().and_then(|b| b.open_audio_sink(default_pcm_len)) else {
        return;
    };

    let mut last_ping = Instant::now();
    let mut pkt = [0u8; 2048];
    while !stopped.load(Ordering::Acquire) {
        if last_ping.elapsed() >= Duration::from_millis(500) {
            send_media_ping(&sock, ping_token.as_ref(), &mut ping_seq);
            last_ping = Instant::now();
        }
        if let Ok(n) = sock.recv(&mut pkt) {
            if n > 0 {
                receiver.push(&pkt[..n], |pcm| {
                    audio_sink.play_sample(pcm);
                });
            }
        }
    }
}

fn run_control_loop(
    control: &mut ControlStream,
    cmd_rx: mpsc::Receiver<SessionCommand>,
    stopped: Arc<AtomicBool>,
    telemetry: Arc<SharedTelemetry>,
    terminated: Arc<AtomicBool>,
    mut live_bitrate: Option<LiveBitrate>,
) {
    let mut last_rtt_update = Instant::now();
    let started = last_rtt_update;
    while !stopped.load(Ordering::Acquire) {
        let seen = telemetry.video_frames_seen.load(Ordering::Relaxed);
        let decoded = telemetry.video_frames_decoded.load(Ordering::Acquire);
        if decoded > 0 {
            control.mark_video_decoded();
        }
        control.observe_video(
            (seen > 0).then_some(seen),
            (decoded > 0).then_some(decoded),
        );

        let mut flushed = false;
        for _ in 0..64 {
            let Ok(cmd) = cmd_rx.try_recv() else {
                break;
            };
            match cmd {
                SessionCommand::Input {
                    bytes,
                    channel,
                    reliable,
                } => {
                    let _ = control.send_input(&bytes, channel, reliable);
                    flushed = true;
                }
                SessionCommand::PiuLink { op, value } => {
                    let _ = control.send_piulink_control(op, value);
                    flushed = true;
                }
                SessionCommand::RequestIdr => {
                    let _ = control.request_idr();
                    flushed = true;
                }
            }
        }
        if flushed {
            control.flush();
        }

        let mut remote_terminated = None;
        if control
            .service(|ev| match ev {
                IncomingControl::Rumble {
                    controller,
                    low,
                    high,
                } => platform::cl_rumble(controller, low, high),
                IncomingControl::RumbleTriggers {
                    controller,
                    left,
                    right,
                } => platform::cl_rumble_triggers(controller, left, right),
                IncomingControl::MotionState {
                    controller,
                    motion_type,
                    rate_hz,
                } => platform::cl_set_motion_event_state(controller, motion_type, rate_hz),
                IncomingControl::ControllerLed {
                    controller,
                    r,
                    g,
                    b,
                } => platform::cl_set_controller_led(controller, r, g, b),
                IncomingControl::HdrMode { enabled, metadata } => {
                    platform::cl_set_hdr_mode(enabled, metadata.as_ref().map(|m| &m[..]));
                }
                IncomingControl::PiuLinkAck { op, value } => {
                    if let Some(rate) = &mut live_bitrate {
                        rate.acknowledge(op as i32, value);
                    }
                    if let Some(slot) = telemetry.piulink_acks.get(op as usize) {
                        slot.store(value, Ordering::Release);
                    }
                }
                IncomingControl::Terminated(code) => {
                    remote_terminated = Some(code);
                }
            })
            .is_err()
        {
            remote_terminated = Some(-1);
        }

        if let Some(code) = remote_terminated {
            if !stopped.load(Ordering::Acquire)
                && terminated
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                platform::cl_connection_terminated_async(code);
            }
            return;
        }

        if last_rtt_update.elapsed() >= Duration::from_millis(200) {
            if let Some((rtt, var)) = control.rtt_info() {
                let packed = (u64::from(rtt) << 32) | u64::from(var);
                telemetry.rtt_packed.store(packed, Ordering::Relaxed);
            }
            last_rtt_update = Instant::now();
        }

        if decoded > 0 {
            if let Some(rate) = &mut live_bitrate {
                let sample = telemetry.bitrate_sample.as_ref()
                    .and_then(|sample| sample.lock().ok()?.take());
                let rtt = (telemetry.rtt_packed.load(Ordering::Relaxed) >> 32) as i32;
                if let Some((op, value)) =
                    rate.poll(started.elapsed().as_millis() as i64, sample, rtt.max(0))
                {
                    let _ = control.send_piulink_control(op, value);
                }
            }
        }

        thread::sleep(Duration::from_millis(2));
    }
}

fn with_session<F, R>(default: R, f: F) -> R
where
    F: FnOnce(&SyncSender<SessionCommand>, &SharedTelemetry) -> R,
{
    let Ok(guard) = ACTIVE_SESSION.lock() else {
        return default;
    };
    let Some(ref s) = *guard else {
        return default;
    };
    f(&s.cmd_tx, &s.telemetry)
}

pub fn host_feature_flags() -> u32 {
    with_session(0, |_, telemetry| telemetry.feature_flags)
}

pub fn estimated_rtt_info() -> i64 {
    with_session(-1i64, |_, tel| tel.rtt_packed.load(Ordering::Relaxed) as i64)
}

pub fn request_idr() {
    with_session((), |tx, _| {
        let _ = tx.try_send(SessionCommand::RequestIdr);
    });
}

pub fn send_piulink_control(op: i32, value: i32) -> i32 {
    if !(0..4).contains(&op) {
        return -1;
    }
    with_session(-2, |tx, tel| {
        if !tel.sunshine {
            return LI_ERR_UNSUPPORTED;
        }
        tel.piulink_acks[op as usize].store(-1, Ordering::Release);
        if tx
            .try_send(SessionCommand::PiuLink { op, value })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

pub fn get_piulink_ack(op: i32) -> i32 {
    if !(0..4).contains(&op) {
        return -1;
    }
    with_session(-1, |_, tel| tel.piulink_acks[op as usize].load(Ordering::Acquire))
}

pub fn send_mouse_move(dx: i16, dy: i16) {
    if dx == 0 && dy == 0 {
        return;
    }
    with_session((), |tx, tel| {
        let mut x = i32::from(dx);
        let mut y = i32::from(dy);
        let mut buf = [0u8; 12];
        loop {
            let more = pointer::pl_pointer_relative(&mut buf, &mut x, &mut y, tel.modern_gen5);
            let _ = tx.try_send(SessionCommand::Input {
                bytes: buf.to_vec(),
                channel: 3,
                reliable: true,
            });
            if !more {
                break;
            }
        }
    });
}

pub fn send_mouse_position(x: i16, y: i16, ref_w: i16, ref_h: i16) {
    send_absolute_pointer(AbsolutePointerInput::Position([x, y]), [ref_w, ref_h]);
}

pub fn send_mouse_move_as_position(dx: i16, dy: i16, ref_w: i16, ref_h: i16) {
    send_absolute_pointer(AbsolutePointerInput::Delta([dx, dy]), [ref_w, ref_h]);
}

fn send_absolute_pointer(input: AbsolutePointerInput, reference: [i16; 2]) {
    with_session((), |tx, telemetry| {
        let Ok(mut pointer) = telemetry.absolute_pointer.lock() else {
            return;
        };
        let Some(packet) = pointer.packet(input, reference) else {
            return;
        };
        let _ = tx.try_send(SessionCommand::Input {
            bytes: packet.to_vec(),
            channel: 3,
            reliable: true,
        });
    });
}

pub fn send_mouse_button(button_event: i8, mouse_button: i8) {
    with_session((), |tx, tel| {
        let mut buf = [0u8; 9];
        pointer::pl_pointer_button(
            &mut buf,
            button_event as u8,
            mouse_button as u8,
            tel.modern_gen5,
        );
        let _ = tx.try_send(SessionCommand::Input {
            bytes: buf.to_vec(),
            channel: 3,
            reliable: true,
        });
    });
}

pub fn send_keyboard_input(key_code: i16, key_action: i8, modifiers: i8, flags: i8) {
    with_session((), |tx, tel| {
        let mut buf = [0u8; 14];
        keyboard::pl_write_key(
            &mut buf,
            key_code as u16,
            key_action as u8,
            modifiers as u8,
            flags as u8,
            tel.sunshine,
        );
        let _ = tx.try_send(SessionCommand::Input {
            bytes: buf.to_vec(),
            channel: 2,
            reliable: true,
        });
    });
}

pub fn send_high_res_scroll(amount: i16) {
    if amount == 0 {
        return;
    }
    with_session((), |tx, tel| {
        let mut buf = [0u8; 14];
        pointer::pl_pointer_scroll(&mut buf, amount, tel.modern_gen5);
        let _ = tx.try_send(SessionCommand::Input {
            bytes: buf.to_vec(),
            channel: 3,
            reliable: true,
        });
    });
}

pub fn send_high_res_hscroll(amount: i16) {
    if amount == 0 {
        return;
    }
    with_session((), |tx, tel| {
        if !tel.sunshine {
            return;
        }
        let mut buf = [0u8; 10];
        pointer::pl_pointer_hscroll(&mut buf, amount);
        let _ = tx.try_send(SessionCommand::Input {
            bytes: buf.to_vec(),
            channel: 3,
            reliable: true,
        });
    });
}

pub fn send_utf8_text(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let Ok(s) = std::str::from_utf8(bytes) else {
        return;
    };
    with_session((), |tx, _| {
        let mut chunk_buf = Vec::with_capacity(32);
        for ch in s.chars() {
            let mut tmp = [0u8; 4];
            let enc = ch.encode_utf8(&mut tmp).as_bytes();
            if chunk_buf.len() + enc.len() > 32 && !chunk_buf.is_empty() {
                let mut pkt = Vec::with_capacity(8 + chunk_buf.len());
                pkt.extend_from_slice(&(4 + chunk_buf.len() as u32).to_be_bytes());
                pkt.extend_from_slice(&0x17u32.to_le_bytes());
                pkt.extend_from_slice(&chunk_buf);
                let _ = tx.try_send(SessionCommand::Input {
                    bytes: pkt,
                    channel: 6,
                    reliable: true,
                });
                chunk_buf.clear();
            }
            chunk_buf.extend_from_slice(enc);
        }
        if !chunk_buf.is_empty() {
            let mut pkt = Vec::with_capacity(8 + chunk_buf.len());
            pkt.extend_from_slice(&(4 + chunk_buf.len() as u32).to_be_bytes());
            pkt.extend_from_slice(&0x17u32.to_le_bytes());
            pkt.extend_from_slice(&chunk_buf);
            let _ = tx.try_send(SessionCommand::Input {
                bytes: pkt,
                channel: 6,
                reliable: true,
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn send_multi_controller(
    controller_number: i16,
    active_mask: i16,
    button_flags: i32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
) {
    with_session((), |tx, tel| {
        let pad = gamepad::Pad {
            slot: controller_number,
            mask: active_mask as u16,
            buttons: button_flags as u32,
            lt,
            rt,
            axes: [lx, ly, rx, ry],
        };
        let mut pkt = [0u8; 34];
        let gen = if tel.modern_gen5 { 7 } else { 4 };
        let slot = unsafe {
            gamepad::pl_pad_write(pkt.as_mut_ptr(), pkt.len(), gen, tel.sunshine, &pad)
        };
        if slot >= 0 {
            let len = if gen >= 5 { 34 } else { 28 };
            let _ = tx.try_send(SessionCommand::Input {
                bytes: pkt[..len].to_vec(),
                channel: 0x10 + slot as u8,
                reliable: true,
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn send_touch_event(
    event_type: u8,
    pointer_id: u32,
    x: f32,
    y: f32,
    pressure: f32,
    major: f32,
    minor: f32,
    rotation: u16,
) -> i32 {
    with_session(-2, |tx, tel| {
        if tel.feature_flags & 0x01 == 0 {
            return LI_ERR_UNSUPPORTED;
        }
        let mut pkt = [0u8; 36];
        pkt[0..4].copy_from_slice(&32u32.to_be_bytes());
        pkt[4..8].copy_from_slice(&0x5500_0002u32.to_le_bytes());
        pkt[8] = event_type;
        pkt[9] = 0;
        pkt[10..12].copy_from_slice(&rotation.to_le_bytes());
        pkt[12..16].copy_from_slice(&pointer_id.to_le_bytes());
        pkt[16..20].copy_from_slice(&x.to_le_bytes());
        pkt[20..24].copy_from_slice(&y.to_le_bytes());
        pkt[24..28].copy_from_slice(&pressure.to_le_bytes());
        pkt[28..32].copy_from_slice(&major.to_le_bytes());
        pkt[32..36].copy_from_slice(&minor.to_le_bytes());
        let reliable = !matches!(event_type, 0x00 | 0x03); // HOVER or MOVE
        if tx
            .try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 4, // CTRL_CHANNEL_TOUCH
                reliable,
            })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub fn send_pen_event(
    event_type: u8,
    tool_type: u8,
    pen_buttons: u8,
    x: f32,
    y: f32,
    pressure: f32,
    major: f32,
    minor: f32,
    rotation: u16,
    tilt: u8,
) -> i32 {
    with_session(-2, |tx, tel| {
        if tel.feature_flags & 0x01 == 0 {
            return LI_ERR_UNSUPPORTED;
        }
        let buttons_changed = if let Ok(mut prev) = tel.pen_buttons.lock() {
            let changed = *prev != pen_buttons;
            *prev = pen_buttons;
            changed
        } else {
            true
        };
        let mut pkt = [0u8; 36];
        pkt[0..4].copy_from_slice(&32u32.to_be_bytes());
        pkt[4..8].copy_from_slice(&0x5500_0003u32.to_le_bytes());
        pkt[8] = event_type;
        pkt[9] = tool_type;
        pkt[10] = pen_buttons;
        pkt[11] = 0;
        pkt[12..16].copy_from_slice(&x.to_le_bytes());
        pkt[16..20].copy_from_slice(&y.to_le_bytes());
        pkt[20..24].copy_from_slice(&pressure.to_le_bytes());
        pkt[24..26].copy_from_slice(&rotation.to_le_bytes());
        pkt[26] = tilt;
        pkt[27] = 0;
        pkt[28..32].copy_from_slice(&major.to_le_bytes());
        pkt[32..36].copy_from_slice(&minor.to_le_bytes());
        let reliable = !matches!(event_type, 0x00 | 0x03) || buttons_changed;
        if tx
            .try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 5, // CTRL_CHANNEL_PEN
                reliable,
            })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

pub fn send_controller_arrival(
    controller_number: u8,
    active_mask: u16,
    ctype: u8,
    supported_buttons: u32,
    capabilities: u16,
) -> i32 {
    let slot = controller_number % 16;
    let rc = with_session(-2, |tx, tel| {
        if tel.sunshine {
            let mut pkt = [0u8; 16];
            pkt[0..4].copy_from_slice(&12u32.to_be_bytes());
            pkt[4..8].copy_from_slice(&0x5500_0004u32.to_le_bytes());
            pkt[8] = slot;
            pkt[9] = ctype;
            pkt[10..12].copy_from_slice(&capabilities.to_le_bytes());
            pkt[12..16].copy_from_slice(&supported_buttons.to_le_bytes());
            let _ = tx.try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 0x10 + slot,
                reliable: true,
            });
        }
        0
    });
    if rc == 0 {
        send_multi_controller(i16::from(slot), active_mask as i16, 0, 0, 0, 0, 0, 0, 0);
    }
    rc
}

pub fn send_controller_touch(
    controller_number: u8,
    event_type: u8,
    pointer_id: u32,
    x: f32,
    y: f32,
    pressure: f32,
) -> i32 {
    let slot = controller_number % 16;
    with_session(-2, |tx, tel| {
        if tel.feature_flags & 0x02 == 0 {
            return LI_ERR_UNSUPPORTED;
        }
        let mut pkt = [0u8; 28];
        pkt[0..4].copy_from_slice(&24u32.to_be_bytes());
        pkt[4..8].copy_from_slice(&0x5500_0005u32.to_le_bytes());
        pkt[8] = slot;
        pkt[9] = event_type;
        pkt[12..16].copy_from_slice(&pointer_id.to_le_bytes());
        pkt[16..20].copy_from_slice(&x.to_le_bytes());
        pkt[20..24].copy_from_slice(&y.to_le_bytes());
        pkt[24..28].copy_from_slice(&pressure.to_le_bytes());
        let reliable = !matches!(event_type, 0x00 | 0x03);
        if tx
            .try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 0x10 + slot,
                reliable,
            })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

pub fn send_controller_motion(
    controller_number: u8,
    motion_type: u8,
    x: f32,
    y: f32,
    z: f32,
) -> i32 {
    let slot = controller_number % 16;
    with_session(-2, |tx, tel| {
        if tel.feature_flags & 0x02 == 0 {
            return LI_ERR_UNSUPPORTED;
        }
        let mut pkt = [0u8; 24];
        pkt[0..4].copy_from_slice(&20u32.to_be_bytes());
        pkt[4..8].copy_from_slice(&0x5500_0006u32.to_le_bytes());
        pkt[8] = slot;
        pkt[9] = motion_type;
        pkt[12..16].copy_from_slice(&x.to_le_bytes());
        pkt[16..20].copy_from_slice(&y.to_le_bytes());
        pkt[20..24].copy_from_slice(&z.to_le_bytes());
        if tx
            .try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 0x10 + slot,
                reliable: false,
            })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

pub fn send_controller_battery(
    controller_number: u8,
    battery_state: u8,
    battery_percentage: u8,
) -> i32 {
    let slot = controller_number % 16;
    with_session(-2, |tx, tel| {
        if !tel.sunshine {
            return LI_ERR_UNSUPPORTED;
        }
        let mut pkt = [0u8; 12];
        pkt[0..4].copy_from_slice(&8u32.to_be_bytes());
        pkt[4..8].copy_from_slice(&0x5500_0007u32.to_le_bytes());
        pkt[8] = slot;
        pkt[9] = battery_state;
        pkt[10] = battery_percentage;
        if tx
            .try_send(SessionCommand::Input {
                bytes: pkt.to_vec(),
                channel: 0x10 + slot,
                reliable: true,
            })
            .is_ok()
        {
            0
        } else {
            -1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{AbsolutePointer, AbsolutePointerInput::*};

    fn absolute_words(packet: [u8; 18]) -> [i16; 5] {
        assert_eq!(packet[..8], [0, 0, 0, 14, 5, 0, 0, 0]);
        [8, 10, 12, 14, 16].map(|index| i16::from_be_bytes([packet[index], packet[index + 1]]))
    }

    #[test]
    fn relative_motion_in_absolute_mode_accumulates_from_session_center() {
        let mut pointer = AbsolutePointer::default();
        for (delta, expected) in [([8, -4], [58, 21]), ([-3, 2], [55, 23]), ([0, -1], [55, 22])] {
            let result = pointer.packet(Delta(delta), [100, 50]).unwrap();
            assert_eq!(absolute_words(result), [expected[0], expected[1], 0, 99, 49]);
        }
    }

    #[test]
    fn absolute_position_anchors_later_deltas_across_reference_sizes_and_edges() {
        let mut pointer = AbsolutePointer::default();
        let anchor = pointer.packet(Position([20, 30]), [101, 51]).unwrap();
        assert_eq!(absolute_words(anchor), [20, 30, 0, 100, 50]);
        assert!(pointer.packet(Delta([8, 8]), [1, 51]).is_none());
        let resized = pointer.packet(Delta([-5, 5]), [201, 101]).unwrap();
        assert_eq!(absolute_words(resized), [35, 65, 0, 200, 100]);
        let clamped = pointer.packet(Delta([i16::MAX, i16::MIN]), [201, 101]).unwrap();
        assert_eq!(absolute_words(clamped), [200, 0, 0, 200, 100]);
        let inward = pointer.packet(Delta([-1, 1]), [201, 101]).unwrap();
        assert_eq!(absolute_words(inward), [199, 1, 0, 200, 100]);
    }
}
