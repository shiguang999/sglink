#[cfg(not(windows))]
fn main() {
    eprintln!("piulink-dxgi-sdr.rs is only used by the Windows Host backend.");
    std::process::exit(1);
}

#[cfg(windows)]
use anyhow::{ensure, Context, Result};
#[cfg(windows)]
use std::{
    io::{self, BufRead, BufWriter, Write},
    mem::ManuallyDrop,
    os::windows::io::{AsRawHandle, FromRawHandle},
    sync::{atomic::{AtomicBool, Ordering}, Arc},
};
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::HMONITOR;
#[cfg(windows)]
#[path = "../dxgi_sdr/capture.rs"]
mod capture;
#[cfg(windows)]
#[path = "../capture_topology.rs"]
mod capture_topology;
#[cfg(windows)]
#[path = "../display_power.rs"]
mod display_power;
#[cfg(windows)]
#[path = "../colorspace.rs"]
mod colorspace;
#[cfg(windows)]
#[path = "../dxgi_sdr/cursor.rs"]
mod cursor;
#[cfg(windows)]
#[path = "../dxgi_sdr/gdi.rs"]
mod gdi;
#[cfg(windows)]
#[path = "../dxgi_sdr/gpu.rs"]
mod gpu;
#[cfg(windows)]
#[path = "../dxgi_sdr/gpu_feed.rs"]
mod gpu_feed;
#[cfg(windows)]
#[path = "../dxgi_sdr/nvenc.rs"]
mod nvenc;
#[cfg(windows)]
#[path = "../dxgi_sdr/scheduling.rs"]
mod scheduling;
#[cfg(windows)]
#[path = "../dxgi_sdr/wgc.rs"]
mod wgc;
#[cfg(windows)]
#[path = "../windows_timer.rs"]
mod windows_timer;
#[cfg(windows)]
#[path = "../dxgi_sdr/white.rs"]
mod white;

#[cfg(windows)]
#[path = "../dxgi_sdr/native_stream.rs"]
mod native_stream;
#[cfg(windows)]
fn main() -> Result<()> {
    match run() {
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        result => result,
    }
}

#[cfg(windows)]
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--probe-rfi"] {
        return native_stream::probe_invalidation();
    }
    if let [flag, codec] = args.as_slice() {
        if flag == "--probe-encoder" {
            return native_stream::probe_encoder(codec.parse()?);
        }
        if flag == "--probe-main10" {
            return native_stream::probe_main10(codec.parse()?);
        }
    }
    if let [flag, codec, depth] = args.as_slice() {
        if flag == "--probe-444" {
            return native_stream::probe_444(codec.parse()?, depth.parse()?);
        }
    }
    if args.first().is_some_and(|s| s == "--nvenc") {
        return native_stream::stream(&args[1..]);
    }
    if let [flag, source, index, monitor] = args.as_slice() {
        if flag == "--publish-capture" {
            return native_stream::publish_capture(source, index.parse()?, monitor.parse()?);
        }
    }
    if let [flag, monitor, width, height, rate] = args.as_slice() {
        if flag == "--gdi" {
            let _dpi = capture::DpiContext::per_monitor();
            let _display_awake = display_power::DisplayAwake::acquire();
            let mut desktop = gdi::Desktop::open(
                HMONITOR(monitor.parse::<usize>()? as _),
                width.parse()?,
                height.parse()?,
            )?;
            return stream_gdi(&mut desktop, frame_period(rate)?, raw_cursor_control());
        }
    }
    let chroma444 = args.last().is_some_and(|arg| arg == "--444");
    let args = &args[..args.len() - usize::from(chroma444)];
    let main10 = args.last().is_some_and(|arg| arg == "--main10");
    let args = &args[..args.len() - usize::from(main10)];
    use colorspace::WgcMode;
    let option = args.last().and_then(|arg| arg.strip_prefix("--"));
    let wgc_mode = option.and_then(WgcMode::from_method);
    let (values, scrgb, pq) = match (option, wgc_mode) {
        (_, Some(mode)) => (&args[..args.len() - 1], mode.captures_linear(), mode == WgcMode::Pq),
        (Some("scrgb-pq"), None) => (&args[..args.len() - 1], true, true),
        (Some("bgra"), None) => (&args[..args.len() - 1], false, false),
        _ => (args, true, false),
    };
    let [index, width, height, rate, csc, monitor] = values else {
        anyhow::bail!("expected output, width, height, refresh fraction, CSC mode and monitor")
    };
    let index = index.parse::<u32>()?;
    let (width, height, csc) = (
        width.parse::<u32>()?,
        height.parse::<u32>()?,
        csc.parse::<i32>()?,
    );
    let period = frame_period(rate)?;
    ensure!(
        (64..=3840).contains(&width)
            && (64..=2160).contains(&height)
            && width % 2 == 0
            && height % 2 == 0
            && (!pq || main10)
            && (0..=if main10 { 5 } else { 3 }).contains(&csc),
        "unsupported capture parameters"
    );
    let _apartment = wgc_mode.is_some().then(wgc::Apartment::initialize).transpose()?;
    let capture_topology::CaptureOutput { factory, adapter, output, desc, .. } =
        capture_topology::open_checked(index, monitor.parse()?)?;
    let _display_awake = display_power::DisplayAwake::acquire();
    let scale = if scrgb && !pq {
        white::white_scale(&desc.DeviceName).context("SDR white unavailable for selected output")?
    } else {
        1.0
    };
    let rotation = if wgc_mode.is_some() {
        0
    } else {
        (4 - desc.Rotation.0.saturating_sub(1)).rem_euclid(4) as u32
    };
    let desired_cursor = raw_cursor_control();
    let mut current_cursor = desired_cursor.load(Ordering::Relaxed);
    let (mut desktop, first_frame) = capture::open_with_first(
        || {
            capture_topology::ensure_current(&factory)?;
            if let Some(mode) = wgc_mode {
                Ok(capture::Source::Graphics(wgc::Capture::open(
                    &adapter, desc.Monitor, mode.captures_linear(), current_cursor,
                )?))
            } else {
                let mut source = capture::Source::Duplication(capture::Desktop::open(&adapter, &output, scrgb, pq)?);
                source.set_cursor_visible(current_cursor);
                Ok(source)
            }
        },
        |source, start| source.first_frame(desc.Monitor, start),
    )?;
    let (first, slice) = first_frame.texture()?;
    let color = colorspace::Colorspace::from_client(csc, i32::from(main10), pq);
    let converter = gpu::Converter::raw(&first, width, height, color, scale, rotation, chroma444)?;
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut out = BufWriter::with_capacity(256 * 1024, &*raw_out);
    converter.render(&first, slice)?;
    drop(first_frame);
    drop(first);
    let timer = windows_timer::Timer::open().context("creating capture deadline timer")?;
    let mut due = Instant::now();
    loop {
        capture_topology::ensure_current(&factory)?;
        converter.read(&mut out)?;
        out.flush()?;
        due += period;
        let desired = desired_cursor.load(Ordering::Relaxed);
        if desired != current_cursor {
            desktop.set_cursor_visible(desired);
            current_cursor = desired;
        }
        if let Some(frame) = desktop.next_for_encode(due, &timer)? {
            let (texture, slice) = frame.texture()?;
            converter.render(&texture, slice)?;
        }
        let now = Instant::now();
        if now >= due + period {
            due = now;
        }
        timer.wait_until(due)?;
    }
}

#[cfg(windows)]
fn frame_period(rate: &str) -> Result<Duration> {
    let (n, d) = rate.split_once('/').context("invalid frame rate")?;
    let (n, d) = (n.parse::<u32>()? as u64, d.parse::<u32>()? as u64);
    ensure!(
        d != 0 && n >= d && n <= 120 * d,
        "unsupported capture frame rate"
    );
    Ok(Duration::from_nanos(1_000_000_000 * d / n))
}

#[cfg(windows)]
fn raw_cursor_control() -> Arc<AtomicBool> {
    let visible = Arc::new(AtomicBool::new(capture::initial_cursor_visibility()));
    let desired = visible.clone();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(value) = capture::cursor_command(&line) {
                desired.store(value, Ordering::Relaxed);
            }
        }
    });
    visible
}

#[cfg(windows)]
fn stream_gdi(desktop: &mut gdi::Desktop, period: Duration, cursor: Arc<AtomicBool>) -> Result<()> {
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut out = BufWriter::with_capacity(256 * 1024, &*raw_out);
    let mut due = Instant::now();
    loop {
        out.write_all(desktop.frame(cursor.load(Ordering::Relaxed))?)?;
        out.flush()?;
        due += period;
        let now = Instant::now();
        if now >= due + period {
            due = now;
        }
        std::thread::sleep(due.saturating_duration_since(now));
    }
}
