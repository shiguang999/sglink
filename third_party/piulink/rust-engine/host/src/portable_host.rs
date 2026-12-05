use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use rustls::{ServerConnection, StreamOwned};
use zeroize::Zeroizing;

use crate::{
    announce, app_id,
    codec_support::CodecSupport,
    enrollment::{Enrollment, Query},
    identity::Identity,
    platform::{self, HostPlatformBackend, VideoCaptureRequest, VideoCodec},
    rtsp_record, video_cipher::VideoCipher, video_header::pl_write_header,
};

struct PortableSession {
    ri_key: [u8; 16],
    ri_key_id: u32,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    stopped: Arc<AtomicBool>,
}

struct PortableHost {
    identity: Identity,
    enrollment: Enrollment,
    platform: Box<dyn HostPlatformBackend>,
    name: String,
    port: u16,
    connections: AtomicUsize,
    current_app: AtomicI32,
    pending_session: Mutex<Option<PortableSession>>,
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn parse_query(uri: &str) -> (&str, Query) {
    let (path, raw_q) = uri.split_once('?').unwrap_or((uri, ""));
    let q = form_urlencoded::parse(raw_q.as_bytes())
        .into_owned()
        .collect::<HashMap<_, _>>();
    (path, q)
}

impl PortableHost {
    fn desktop_id() -> i32 {
        app_id::application_ids(b"Desktop", 0)[0]
    }

    fn server_info(&self, local_ip: IpAddr, authenticated: bool) -> String {
        let state = if self.current_app.load(Ordering::Acquire) != 0 {
            "SUNSHINE_SERVER_BUSY"
        } else {
            "SUNSHINE_SERVER_FREE"
        };
        let pair_status = i32::from(authenticated);
        let current = self.current_app.load(Ordering::Acquire);
        let https_port = self.port.saturating_sub(5);
        let codecs = CodecSupport {
            hevc: 2,
            av1: 1,
            yuv444: [false; 3],
            yuv444_10: [false; 3],
            invalidate: false,
        };
        let displays = self.platform.enumerate_displays();
        let (dw, dh) = displays
            .first()
            .map_or((1920, 1080), |d| (d.width, d.height));
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
            <root status_code=\"200\">\
            <hostname>{}</hostname>\
            <appversion>7.1.431.-1</appversion>\
            <GfeVersion>3.23.0.74</GfeVersion>\
            <uniqueid>{}</uniqueid>\
            <HttpsPort>{https_port}</HttpsPort>\
            <ExternalPort>{}</ExternalPort>\
            <MaxLumaPixelsHEVC>{}</MaxLumaPixelsHEVC>\
            <mac>00:00:00:00:00:00</mac>\
            <LocalIP>{local_ip}</LocalIP>\
            <ServerCodecModeSupport>{}</ServerCodecModeSupport>\
            <PairStatus>{pair_status}</PairStatus>\
            <currentgame>{current}</currentgame>\
            <state>{state}</state>\
            <SupportedDisplayMode><DisplayMode><Width>{dw}</Width><Height>{dh}</Height><RefreshRate>60</RefreshRate></DisplayMode></SupportedDisplayMode>\
            </root>",
            escape_xml(&self.name),
            escape_xml(&self.identity.id),
            self.port,
            codecs.max_hevc_luma(),
            codecs.flags(),
        )
    }

    fn serve_http_request(
        &self,
        stream: &mut dyn ReadWrite,
        peer: SocketAddr,
        local: SocketAddr,
        owner_der: Option<&[u8]>,
    ) -> Result<()> {
        let mut buf = [0u8; 16384];
        let mut used = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let header_end = loop {
            ensure!(std::time::Instant::now() < deadline, "HTTP header read timed out");
            let n = stream.read(&mut buf[used..])?;
            if n == 0 {
                return Ok(());
            }
            used += n;
            if let Some(pos) = buf[..used].windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            ensure!(used < buf.len(), "HTTP header too large");
        };

        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        req.parse(&buf[..header_end])?;
        let uri = req.path.unwrap_or("/");
        let (path, q) = parse_query(uri);
        let authenticated = match owner_der {
            Some(der) => self.identity.authorized(der).unwrap_or(false),
            None => false,
        };

        let (code, xml) = match path {
            "/serverinfo" => (200, self.server_info(local.ip(), authenticated)),
            "/pair" if authenticated && q.get("phrase").map(String::as_str) == Some("pairchallenge") => {
                (200, "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><paired>1</paired></root>".into())
            }
            "/pair" => match self.enrollment.handle(&self.identity, peer.ip(), &q) {
                Ok((tag, val)) => {
                    let extra = if tag.is_empty() {
                        String::new()
                    } else {
                        format!("<{tag}>{val}</{tag}>")
                    };
                    (
                        200,
                        format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><paired>1</paired>{extra}</root>"),
                    )
                }
                Err(_) => (
                    200,
                    "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><paired>0</paired></root>".into(),
                ),
            },
            "/unpair" => {
                self.enrollment
                    .cancel(peer.ip(), q.get("uniqueid").map(String::as_str));
                (200, "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"/>".into())
            }
            "/applist" if authenticated => {
                let id = Self::desktop_id();
                (
                    200,
                    format!(
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><App><IsHdrSupported>0</IsHdrSupported><AppTitle>Desktop</AppTitle><ID>{id}</ID></App></root>"
                    ),
                )
            }
            "/launch" | "/resume" if authenticated => {
                let mut ri_key = [0u8; 16];
                if let Some(khex) = q.get("rikey") {
                    let _ = hex::decode_to_slice(khex, &mut ri_key);
                }
                let ri_key_id = q
                    .get("rikeyid")
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0) as u32;
                let (mut width, mut height, mut fps) = (1920u32, 1080u32, 60u32);
                if let Some(mode) = q.get("mode") {
                    let parts: Vec<_> = mode.split('x').collect();
                    if parts.len() == 3 {
                        width = parts[0].parse().unwrap_or(1920);
                        height = parts[1].parse().unwrap_or(1080);
                        fps = parts[2].parse().unwrap_or(60);
                    }
                }
                let rtsp_port = self.port + 21;
                let stopped = Arc::new(AtomicBool::new(false));
                if let Some(prev) = self.pending_session.lock().unwrap().replace(PortableSession {
                    ri_key,
                    ri_key_id,
                    width,
                    height,
                    fps,
                    bitrate_kbps: 10_000,
                    stopped,
                }) {
                    prev.stopped.store(true, Ordering::Release);
                }
                self.current_app.store(Self::desktop_id(), Ordering::Release);
                let field = if path == "/resume" { "resume" } else { "gamesession" };
                let host_fmt = match local.ip() {
                    IpAddr::V4(v4) => format!("{v4}:{rtsp_port}"),
                    IpAddr::V6(v6) => format!("[{v6}]:{rtsp_port}"),
                };
                (
                    200,
                    format!(
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><sessionUrl0>rtspenc://{host_fmt}</sessionUrl0><{field}>1</{field}></root>"
                    ),
                )
            }
            "/cancel" if authenticated => {
                if let Some(prev) = self.pending_session.lock().unwrap().take() {
                    prev.stopped.store(true, Ordering::Release);
                }
                self.current_app.store(0, Ordering::Release);
                (
                    200,
                    "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><cancel>1</cancel></root>".into(),
                )
            }
            "/applist" | "/launch" | "/resume" | "/cancel" => (403, String::new()),
            _ => (404, String::new()),
        };

        let status_text = match code {
            200 => "OK",
            403 => "Forbidden",
            _ => "Not Found",
        };
        let response = format!(
            "HTTP/1.1 {code} {status_text}\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            xml.len(),
            xml
        );
        stream.write_all(response.as_bytes())?;
        stream.flush()?;
        Ok(())
    }

    fn serve_socket(self: &Arc<Self>, socket: TcpStream, secure: bool) -> Result<()> {
        let _ = socket.set_nodelay(true);
        socket.set_read_timeout(Some(Duration::from_secs(10)))?;
        socket.set_write_timeout(Some(Duration::from_secs(10)))?;
        let peer = socket.peer_addr()?;
        let local = socket.local_addr()?;
        if !secure {
            let mut s = socket;
            let res = self.serve_http_request(&mut s, peer, local, None);
            let _ = s.shutdown(std::net::Shutdown::Write);
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.read(&mut [0u8; 64]);
            return res;
        }
        let (tls_cfg, _) = self.identity.tls()?;
        let conn = ServerConnection::new(tls_cfg)?;
        let mut tls_stream = StreamOwned::new(conn, socket);
        let hs_deadline = std::time::Instant::now() + Duration::from_secs(10);
        while tls_stream.conn.is_handshaking() {
            ensure!(std::time::Instant::now() < hs_deadline, "TLS handshake timed out");
            let (rd, wr) = tls_stream.conn.complete_io(&mut tls_stream.sock)?;
            if rd == 0 && wr == 0 && tls_stream.conn.is_handshaking() {
                anyhow::bail!("TLS handshake EOF");
            }
        }
        let peer_cert = tls_stream
            .conn
            .peer_certificates()
            .and_then(|c| c.first())
            .map(|c| c.as_ref().to_vec());
        self.serve_http_request(&mut tls_stream, peer, local, peer_cert.as_deref())?;
        tls_stream.conn.send_close_notify();
        tls_stream.flush()?;
        let _ = tls_stream.sock.shutdown(std::net::Shutdown::Write);
        let _ = tls_stream.sock.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = tls_stream.sock.read(&mut [0u8; 64]);
        Ok(())
    }

    fn serve_rtsp_loop(self: Arc<Self>, listener: TcpListener) {
        for incoming in listener.incoming().flatten() {
            let host = Arc::clone(&self);
            thread::spawn(move || {
                let _ = host.handle_rtsp_client(incoming);
            });
        }
    }

    fn handle_rtsp_client(&self, mut stream: TcpStream) -> Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let (key, width, height, fps, mut bitrate_kbps, stopped) = {
            let guard = self.pending_session.lock().unwrap();
            let s = guard.as_ref().context("no pending session")?;
            (
                s.ri_key,
                s.width,
                s.height,
                s.fps,
                s.bitrate_kbps,
                Arc::clone(&s.stopped),
            )
        };
        let mut host_seq = 1u32;
        let mut codec = VideoCodec::H264;
        let video_port = self.port + 9;
        let control_port = self.port + 10;
        let audio_port = self.port + 11;

        loop {
            let mut hdr = [0u8; rtsp_record::HEADER];
            if stream.read_exact(&mut hdr).is_err() {
                break;
            }
            let Some(len) = rtsp_record::encrypted_payload_length(hdr[..4].try_into().unwrap()) else {
                break;
            };
            let mut record = vec![0u8; rtsp_record::HEADER + len as usize];
            record[..rtsp_record::HEADER].copy_from_slice(&hdr);
            stream.read_exact(&mut record[rtsp_record::HEADER..])?;
            ensure!(rtsp_record::open(&key, false, &mut record), "invalid RTSP GCM tag");
            let req_text = String::from_utf8_lossy(&record[rtsp_record::HEADER..]);
            let first_line = req_text.lines().next().unwrap_or("");
            let method = first_line.split_whitespace().next().unwrap_or("");
            let cseq = req_text
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim().eq_ignore_ascii_case("CSeq").then(|| v.trim().to_owned())
                })
                .unwrap_or_else(|| "1".into());

            let (headers_extra, body) = match method {
                "OPTIONS" => (String::new(), String::new()),
                "DESCRIBE" => {
                    let sdp = "v=0\r\ns=PiuLink Unified Host\r\na=x-ss-general.featureFlags:3\r\na=x-nv-video[0].refPicInvalidation:0\r\nm=video 0  96\r\na=rtpmap:96 H264/90000\r\nm=video 0  97\r\na=rtpmap:97 HEVC/90000\r\n".to_owned();
                    ("Content-Type: application/sdp\r\n".to_owned(), sdp)
                }
                "SETUP" => {
                    let target = first_line.split_whitespace().nth(1).unwrap_or("");
                    let server_port = if target.contains("streamid=audio") {
                        audio_port
                    } else if target.contains("streamid=video") {
                        video_port
                    } else {
                        control_port
                    };
                    (
                        format!(
                            "Session: DEADBEEFCAFE;timeout = 90\r\nTransport: unicast;server_port={server_port}\r\n"
                        ),
                        String::new(),
                    )
                }
                "ANNOUNCE" => {
                    if let Some((_, sdp_body)) = req_text.split_once("\r\n\r\n") {
                        if sdp_body.contains("HEVC/90000") || sdp_body.contains("sprop-parameter-sets") {
                            codec = VideoCodec::Hevc;
                        }
                        if let Some(offer) = announce::parse(sdp_body.as_bytes()) {
                            if offer.bitrate > 0 {
                                bitrate_kbps = offer.bitrate as u32;
                            }
                        }
                    }
                    (String::new(), String::new())
                }
                "PLAY" => {
                    let resp = format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: DEADBEEFCAFE\r\n\r\n"
                    );
                    let mut out = vec![0u8; rtsp_record::HEADER + resp.len()];
                    out[rtsp_record::HEADER..].copy_from_slice(resp.as_bytes());
                    rtsp_record::seal(&key, true, host_seq, &mut out);
                    stream.write_all(&out)?;
                    stream.flush()?;
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    self.spawn_portable_media(
                        key,
                        width,
                        height,
                        fps,
                        bitrate_kbps,
                        codec,
                        video_port,
                        stopped,
                    );
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.read(&mut [0u8; 64]);
                    return Ok(());
                }
                _ => (String::new(), String::new()),
            };

            let content_len = if body.is_empty() {
                String::new()
            } else {
                format!("Content-Length: {}\r\n", body.len())
            };
            let resp = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{headers_extra}{content_len}\r\n{body}");
            let mut out = vec![0u8; rtsp_record::HEADER + resp.len()];
            out[rtsp_record::HEADER..].copy_from_slice(resp.as_bytes());
            rtsp_record::seal(&key, true, host_seq, &mut out);
            host_seq = host_seq.wrapping_add(1);
            stream.write_all(&out)?;
            stream.flush()?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_portable_media(
        &self,
        key: [u8; 16],
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec: VideoCodec,
        video_port: u16,
        stopped: Arc<AtomicBool>,
    ) {
        let req = VideoCaptureRequest {
            display_id: None,
            width,
            height,
            fps,
            bitrate_kbps,
            codec,
        };
        let Ok(mut child) = self.platform.spawn_ffmpeg_annexb(&req) else {
            return;
        };
        thread::spawn(move || {
            let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, video_port)) else {
                let _ = child.kill();
                return;
            };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
            let mut ping_buf = [0u8; 64];
            let Ok((_, client_video_peer)) = sock.recv_from(&mut ping_buf) else {
                let _ = child.kill();
                return;
            };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill();
                return;
            };
            let Some(mut cipher) = VideoCipher::new(&key) else {
                let _ = child.kill();
                return;
            };
            let mut frame_index = 1u32;
            let mut seq = 0u16;
            let mut chunk = vec![0u8; 1016];
            while !stopped.load(Ordering::Acquire) {
                let Ok(n) = stdout.read(&mut chunk) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                let mut hdr8 = [0u8; 8];
                pl_write_header(&mut hdr8, n, 1024, frame_index == 1, false, 0);
                let mut body = Vec::with_capacity(8 + n);
                body.extend_from_slice(&hdr8);
                body.extend_from_slice(&chunk[..n]);
                let mut enc_hdr = [0u8; 32];
                if cipher.seal(frame_index, &mut enc_hdr, &mut body) {
                    let mut pkt = Vec::with_capacity(32 + 16 + body.len());
                    pkt.extend_from_slice(&enc_hdr);
                    let mut rtp = [0u8; 16];
                    rtp[0] = 0x80;
                    rtp[2..4].copy_from_slice(&seq.to_be_bytes());
                    pkt.extend_from_slice(&rtp);
                    pkt.extend_from_slice(&body);
                    let _ = sock.send_to(&pkt, client_video_peer);
                }
                seq = seq.wrapping_add(1);
                frame_index = frame_index.wrapping_add(1);
            }
            let _ = child.kill();
        });
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

pub fn run() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    ensure!(
        args.len() >= 4,
        "usage: piulink-stream-host PROFILE HTTP_PORT HOST_NAME"
    );
    let profile = PathBuf::from(&args[1]);
    let port: u16 = args[2].parse()?;
    ensure!(port > 5 && port <= u16::MAX - 21, "invalid base port");
    let name = args[3].clone();

    let bind_ip: IpAddr = env::var("PIULINK_BIND_ADDRESS")
        .unwrap_or_else(|_| "0.0.0.0".into())
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));

    let identity = Identity::open_or_create(&profile)?;
    let platform = platform::active_backend();
    println!(
        "PiuLink Unified Host ({}) initialized profile {}",
        platform.os_name(),
        profile.display()
    );

    let http = TcpListener::bind((bind_ip, port))?;
    let https = TcpListener::bind((bind_ip, port - 5))?;
    let rtsp = TcpListener::bind((bind_ip, port + 21))?;

    let host = Arc::new(PortableHost {
        identity,
        enrollment: Enrollment::default(),
        platform,
        name,
        port,
        connections: AtomicUsize::new(0),
        current_app: AtomicI32::new(0),
        pending_session: Mutex::new(None),
    });

    let pin_host = Arc::clone(&host);
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = Zeroizing::new(String::new());
            if !matches!(input.read_line(&mut line), Ok(n) if n > 0) {
                break;
            }
            if let Some((nonce, pin)) = line.trim().split_once(' ') {
                if pin_host.enrollment.approve(nonce, pin).is_err() {
                    eprintln!("No matching pending PIN request");
                }
            }
        }
    });

    let rtsp_host = Arc::clone(&host);
    thread::spawn(move || rtsp_host.serve_rtsp_loop(rtsp));

    let https_host = Arc::clone(&host);
    thread::spawn(move || {
        for sock in https.incoming().flatten() {
            if https_host.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
                https_host.connections.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let h = Arc::clone(&https_host);
            thread::spawn(move || {
                let _ = h.serve_socket(sock, true);
                h.connections.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });

    println!("PiuLink Rust Host listening on {bind_ip} port {port}");
    for sock in http.incoming().flatten() {
        if host.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
            host.connections.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let h = Arc::clone(&host);
        thread::spawn(move || {
            let _ = h.serve_socket(sock, false);
            h.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
    Ok(())
}
