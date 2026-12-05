use crate::{
    encoder_policy::{self, Backend, Probe, Selection},
    engine_config::{EncoderOptions, VideoSettings},
};
use std::os::windows::process::CommandExt;
use std::{
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{s, w},
    Win32::{
        Foundation::FreeLibrary,
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1},
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    },
};

pub use encoder_policy::Codec;
pub(crate) mod vendor_frames;
use vendor_frames::VendorFrames;

impl Codec {
    pub fn format(self) -> &'static str {
        match self {
            Self::Avc => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }
    pub const ALL: [Self; 3] = [Self::Avc, Self::Hevc, Self::Av1];

    pub fn index(self) -> usize {
        match self {
            Self::Avc => 0,
            Self::Hevc => 1,
            Self::Av1 => 2,
        }
    }
    #[cfg(test)]
    pub fn random_access(self, frame: &[u8]) -> bool {
        frame.windows(4).any(|p| {
            p[..3] == [0, 0, 1]
                && crate::annexb::header_kind(p[3], self == Self::Hevc)
                    == crate::annexb::Kind::Reference
        })
    }
}

pub fn pixel_format(main10: bool, chroma444: bool) -> &'static str {
    match (main10, chroma444) {
        (false, false) => "nv12",
        (true, false) => "p010le",
        (false, true) => "yuv444p",
        (true, true) => "yuv444p10le",
    }
}

pub(crate) fn ffmpeg_for_backend(primary: &std::path::Path, backend: Backend) -> std::path::PathBuf {
    if VendorFrames::for_backend(backend).is_some() {
        let vendor = primary.with_file_name("vendor").join("ffmpeg-vendor.exe");
        if vendor.is_file() {
            return vendor;
        }
    }
    primary.to_owned()
}

#[test]
fn vendor_encoders_use_the_staged_worker_and_old_installations_use_primary() {
    let root = tempfile::tempdir().unwrap();
    let primary = root.path().join("ffmpeg.exe");
    let vendor = root.path().join("vendor").join("ffmpeg-vendor.exe");
    assert_eq!(ffmpeg_for_backend(&primary, Backend::QuickSync), primary);
    std::fs::create_dir(vendor.parent().unwrap()).unwrap();
    std::fs::write(&vendor, []).unwrap();
    for backend in Backend::ORDER {
        let expected = match backend {
            Backend::AmdVce | Backend::QuickSync => &vendor,
            _ => &primary,
        };
        assert_eq!(&ffmpeg_for_backend(&primary, backend), expected);
    }
}

#[test]
#[ignore = "requires a staged vendor worker, bundled primary FFmpeg and no AMD or Intel GPU"]
fn staged_vendor_probes_fall_back_to_software_without_vendor_hardware() {
    let primary = crate::media::encoder_path().unwrap();
    assert_ne!(ffmpeg_for_backend(&primary, Backend::QuickSync), primary);
    assert!(!adapter_present(0x1002) && !adapter_present(0x8086));
    for preferred in [Backend::AmdVce, Backend::QuickSync] {
        let settings = VideoSettings::read(&format!("encoder={}", preferred.name()));
        let selection = select_for_displays(true, &settings, |backend| match backend {
            Backend::AmdVce | Backend::QuickSync => {
                let result = caps(backend, settings.encoder_options).profile;
                assert!(!result.avc);
                result
            }
            Backend::Software => caps(backend, settings.encoder_options).profile,
            // Restrict this fixture to the two missing vendors and the software fallback.
            _ => Probe::default(),
        }).unwrap().unwrap();
        assert_eq!(selection.backend, Backend::Software);
        let automatic = select_for_displays(true, &settings, |backend| {
            caps(backend, settings.encoder_options).profile
        }).unwrap().unwrap();
        assert!(!matches!(automatic.backend, Backend::AmdVce | Backend::QuickSync));
        eprintln!("Requested {}, selected {}", preferred.name(), automatic.backend.name());
    }
}

impl Backend {
    pub fn encoder(self, codec: Codec) -> Option<&'static str> {
        let encoders = match self {
            Self::Nvenc => ["h264_nvenc", "hevc_nvenc", "av1_nvenc"],
            Self::QuickSync => ["h264_qsv", "hevc_qsv", "av1_qsv"],
            Self::AmdVce => ["h264_amf", "hevc_amf", "av1_amf"],
            Self::MediaFoundation => ["h264_mf", "hevc_mf", "av1_mf"],
            // The optional software AV1 path is configured separately.
            Self::Software => ["libx264", "libx265", ""],
        };
        let name = encoders[codec.index()];
        (!name.is_empty()).then_some(name)
    }

    pub fn configure(
        self,
        command: &mut Command,
        codec: Codec,
        kbps: u32,
        fps: u32,
        refs: u32,
        options: EncoderOptions,
    ) -> bool {
        if self == Self::Software && codec == Codec::Av1 {
            let Some(preset) = options.software_av1_preset else {
                return false;
            };
            command.args([
                "-c:v", "libsvtav1",
                "-preset", preset,
                "-bufsize", &format!("{}k", (kbps / fps).max(1)),
                "-svtav1-params", "pred-struct=1:lookahead=0:rtc=1",
            ]);
            return true;
        }
        let Some(name) = self.encoder(codec) else {
            return false;
        };
        command.args(["-c:v", name]);
        match self {
            Self::Nvenc => {
                command.args([
                    "-preset",
                    &format!("p{}", options.nvenc.preset.unwrap_or(2)),
                    "-tune",
                    "ull",
                    "-bf",
                    "0",
                    "-delay",
                    "0",
                    "-zerolatency",
                    "1",
                    "-rc",
                    "cbr",
                    "-bufsize",
                    &format!("{}k", (kbps / fps).max(1)),
                    "-refs",
                    "1",
                ]);
                if refs != 0 {
                    command.args(["-dpb_size", &refs.to_string()]);
                }
                if let Some(pass) = options.nvenc.multipass {
                    let value = match pass {
                        "disabled" => "disabled",
                        "full_res" => "fullres",
                        _ => "qres",
                    };
                    command.args(["-multipass", value]);
                }
                match codec {
                    Codec::Avc => {
                        command.args(["-aud", "1", "-bsf:v", "filter_units=remove_types=12"])
                    }
                    Codec::Hevc => {
                        command.args(["-aud", "1", "-bsf:v", "filter_units=remove_types=38"])
                    }
                    Codec::Av1 => command,
                };
            }
            Self::QuickSync => {
                command.args([
                    "-preset",
                    options.qsv_preset.unwrap_or("medium"),
                    "-async_depth",
                    "1",
                    "-forced_idr",
                    "1",
                    "-low_delay_brc",
                    "1",
                    "-bf",
                    "0",
                ]);
                if codec == Codec::Avc {
                    if let Some(cavlc) = options.qsv_cavlc {
                        command.args(["-cavlc", if cavlc { "1" } else { "0" }]);
                    }
                }
            }
            Self::AmdVce => {
                command.args([
                    "-usage",
                    options.amf_usage.unwrap_or("lowlatency"),
                    "-forced_idr",
                    "1",
                    "-rc",
                    options.amf_rate.unwrap_or("cbr"),
                ]);
                if let Some(quality) = options.amf_quality {
                    command.args(["-quality", quality]);
                }
                if codec == Codec::Avc {
                    if let Some(coder) = options.amf_coder {
                        command.args(["-coder", coder]);
                    }
                }
                if codec == Codec::Hevc {
                    command.args(["-header_insertion_mode", "idr"]);
                }
            }
            Self::MediaFoundation => {
                command.args([
                    "-hw_encoding",
                    "1",
                    "-rate_control",
                    "cbr",
                    "-scenario",
                    "display_remoting",
                ]);
            }
            Self::Software => {
                command.args([
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-bufsize",
                    &format!("{kbps}k"),
                ]);
                if refs != 0 {
                    command.args(["-refs", &refs.to_string()]);
                }
                match codec {
                    Codec::Avc => {
                        command.args(["-x264-params", "aud=1:repeat-headers=1:scenecut=0"])
                    }
                    Codec::Hevc => command.args([
                        "-x265-params",
                        "info=0:aud=1:repeat-headers=1:scenecut=0:open-gop=0",
                    ]),
                    Codec::Av1 => unreachable!("software AV1 is not selected"),
                };
            }
        }
        true
    }
}

#[derive(Debug)]
pub struct NoActiveDisplay;

pub fn select(settings: &VideoSettings) -> Result<Option<Selection>, NoActiveDisplay> {
    select_for_displays(crate::display::encoder_probing_allowed(), settings, |backend| {
        caps(backend, settings.encoder_options).profile
    })
}

fn select_for_displays(
    allowed: bool,
    settings: &VideoSettings,
    probe: impl FnMut(Backend) -> Probe,
) -> Result<Option<Selection>, NoActiveDisplay> {
    // Check CCD before touching cached DXGI factories or launching probe processes.
    if !allowed {
        return Err(NoActiveDisplay);
    }
    Ok(encoder_policy::select(
        settings.encoder.as_deref(),
        settings.hevc,
        settings.av1,
        probe,
    ))
}

#[test]
fn inactive_displays_skip_probes_and_the_next_selection_can_recover() {
    let settings = VideoSettings::read("encoder=software");
    let mut probes = 0;
    for allowed in [false, true, false, true] {
        let before = probes;
        let selected = select_for_displays(allowed, &settings, |_| {
            probes += 1;
            Probe { avc: true, ..Probe::default() }
        });
        if allowed {
            assert_eq!(selected.unwrap().unwrap().backend, Backend::Software);
            assert_eq!(probes, before + 1);
        } else {
            assert!(matches!(selected, Err(NoActiveDisplay)));
            assert_eq!(probes, before);
        }
    }
}

struct ProbedBackend {
    factory: Option<IDXGIFactory1>,
    checked: Instant,
    modes: EncoderModes,
    options: EncoderOptions,
}

#[derive(Clone, Copy, Default)]
struct EncoderModes {
    profile: Probe,
    hardware_420: [[bool; 2]; 3],
}

impl EncoderModes {
    fn tested_input(self, vendor: VendorFrames, codec: Codec, main10: bool) -> Option<VendorFrames> {
        self.hardware_420[codec.index()][usize::from(main10)].then_some(vendor)
    }
}

pub(crate) fn hardware_frames(
    backend: Backend,
    codec: Codec,
    main10: bool,
    chroma444: bool,
    options: EncoderOptions,
) -> Option<VendorFrames> {
    if chroma444 {
        return None;
    }
    let vendor = VendorFrames::for_backend(backend)?;
    caps(backend, options).tested_input(vendor, codec, main10)
}

#[test]
fn hardware_input_requires_a_real_probe_for_the_requested_codec_and_depth() {
    let mut modes = EncoderModes::default();
    modes.profile.avc = true;
    assert_eq!(modes.tested_input(VendorFrames::Amf, Codec::Avc, false), None);
    modes.hardware_420[Codec::Hevc.index()][1] = true;
    assert_eq!(modes.tested_input(VendorFrames::Qsv, Codec::Hevc, true), Some(VendorFrames::Qsv));
    assert_eq!(modes.tested_input(VendorFrames::Qsv, Codec::Hevc, false), None);
    assert_eq!(modes.tested_input(VendorFrames::Qsv, Codec::Av1, true), None);
}

fn caps(backend: Backend, options: EncoderOptions) -> EncoderModes {
    static CACHE: [Mutex<Option<ProbedBackend>>; 5] = [const { Mutex::new(None) }; 5];
    let index = Backend::ORDER
        .iter()
        .position(|&item| item == backend)
        .unwrap();
    let mut cache = CACHE[index].lock().unwrap();
    if let Some(probed) = cache.as_ref() {
        let topology_current = probed.factory.as_ref().map_or_else(
            || probed.checked.elapsed() < Duration::from_secs(60),
            |factory| unsafe { factory.IsCurrent().as_bool() },
        );
        if probed.options == options && topology_current
            && (probed.modes.profile.avc || probed.checked.elapsed() < Duration::from_secs(8))
        {
            return probed.modes;
        }
    }
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok();
    let mut modes = EncoderModes::default();
    modes.profile = probe_backend(backend, options, &mut modes.hardware_420);
    *cache = Some(ProbedBackend {
        factory,
        checked: Instant::now(),
        modes,
        options,
    });
    modes
}

pub(crate) fn configure_nvenc_worker(command: &mut Command, options: crate::engine_config::NvencOptions) {
    const PRESET: &str = "PIULINK_CAPTURE_NVENC_PRESET";
    if let Some(preset) = options.preset {
        command.env(PRESET, preset.to_string());
    } else {
        command.env_remove(PRESET);
    }
    for (key, value) in [
        ("PIULINK_CAPTURE_NVENC_MULTIPASS", options.multipass),
        ("PIULINK_CAPTURE_NVENC_SPLIT", options.split),
    ] {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
}

fn probe_backend(
    backend: Backend,
    options: EncoderOptions,
    hardware_420: &mut [[bool; 2]; 3],
) -> Probe {
    let vendor = VendorFrames::for_backend(backend).filter(|input| adapter_present(input.vendor()));
    let amf_version = if backend == Backend::AmdVce { amf_runtime_version() } else { None };
    let native = |args: &[&str]| {
        backend == Backend::Nvenc
            && crate::media::encoder_path().is_ok_and(|path| {
                let mut command = Command::new(path.with_file_name("piulink-dxgi-sdr.exe"));
                configure_nvenc_worker(&mut command, options.nvenc);
                run_probe(command.args(args).stdout(Stdio::null()))
            })
    };
    let mut check = |codec: Codec, main10, chroma444| {
        // Both the CPU-frame fallback and the hardware upload can use a GPU
        // distinct from the one that owns the monitor.
        if !encoder_policy::windows_hardware_profile_allowed(backend, codec, main10, chroma444, amf_version) {
            return false;
        }
        let id = &codec.index().to_string();
        let supported = if chroma444 {
            native(&["--probe-444", id, if main10 { "10" } else { "8" }])
        } else if main10 {
            native(&["--probe-main10", id])
        } else {
            native(&["--probe-encoder", id])
        };
        if let Some(input) = vendor.filter(|_| !chroma444) {
            if probe_ffmpeg(backend, codec, main10, false, options, Some(input)) {
                hardware_420[codec.index()][usize::from(main10)] = true;
                return true;
            }
        }
        supported || (!(backend == Backend::Nvenc && (chroma444 || main10))
            && probe_ffmpeg(backend, codec, main10, chroma444, options, None))
    };
    if !check(Codec::Avc, false, false) {
        return Probe::default();
    }
    let mut probe = Probe {
        avc: true,
        invalidate: native(&["--probe-rfi"]),
        ..Probe::default()
    };
    let mut support = |codec| {
        if !check(codec, false, false) {
            1
        } else if check(codec, true, false) {
            3
        } else {
            2
        }
    };
    probe.hevc = support(Codec::Hevc);
    probe.av1 = support(Codec::Av1);
    for (codec, mode) in Codec::ALL.into_iter().zip([2, probe.hevc, probe.av1]) {
        if mode >= 2 {
            probe.yuv444[codec.index()] = check(codec, false, true);
            probe.yuv444_10[codec.index()] =
                mode == 3 && probe.yuv444[codec.index()] && check(codec, true, true);
        }
    }
    probe
}

fn adapter_present(vendor: u32) -> bool {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return false;
        };
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            if adapter.GetDesc1().is_ok_and(|desc| desc.VendorId == vendor) {
                return true;
            }
        }
    }
    false
}

fn amf_runtime_version() -> Option<u64> {
    #[cfg(target_pointer_width = "64")]
    let runtime_name = w!("amfrt64.dll");
    #[cfg(target_pointer_width = "32")]
    let runtime_name = w!("amfrt32.dll");

    // Factory.h defines AMFQueryVersion_Fn as a C calling convention function
    // returning AMF_RESULT, with an amf_uint64 output pointer.
    unsafe {
        let library = LoadLibraryExW(runtime_name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let version = GetProcAddress(library, s!("AMFQueryVersion")).and_then(|symbol| {
            let query = std::mem::transmute::<_, unsafe extern "C" fn(*mut u64) -> i32>(symbol);
            let mut version = 0;
            (query(&mut version) == 0).then_some(version)
        });
        let _ = FreeLibrary(library);
        version
    }
}

fn probe_ffmpeg(
    backend: Backend,
    codec: Codec,
    main10: bool,
    chroma444: bool,
    options: EncoderOptions,
    vendor: Option<VendorFrames>,
) -> bool {
    let Ok(path) = crate::media::encoder_path() else {
        return false;
    };
    if backend == Backend::MediaFoundation && (main10 || chroma444)
        || backend == Backend::AmdVce && chroma444
        || backend == Backend::Software && codec == Codec::Av1
            && (chroma444 || options.software_av1_preset.is_none())
    {
        return false;
    }
    let Ok(output) = tempfile::tempfile() else {
        return false;
    };
    let Ok(writer) = output.try_clone() else {
        return false;
    };
    let format = match (backend, main10, chroma444) {
        (Backend::Software, false, false) => "yuv420p",
        (Backend::Software, true, false) => "yuv420p10le",
        _ => pixel_format(main10, chroma444),
    };
    let mut command = Command::new(ffmpeg_for_backend(&path, backend));
    if let Some(vendor) = vendor {
        vendor.device(&mut command);
    }
    command.args([
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        &format!("color=size=320x240:rate=30,format={format}"),
    ]);
    if let Some(vendor) = vendor {
        vendor.upload(&mut command);
    } else {
        // An implicit conversion could make a codec pass with lower bit depth or chroma.
        command.args(["-pix_fmt", &format!("+{format}")]);
    }
    command.args([
        "-frames:v",
        "1",
        "-g",
        "30",
        "-b:v",
        "3000k",
        "-maxrate",
        "3000k",
    ]);
    if !backend.configure(&mut command, codec, 3000, 30, 0, options) {
        return false;
    }
    let mux = if codec == Codec::Av1 {
        "obu"
    } else {
        codec.format()
    };
    run_probe(command.args(["-f", mux, "pipe:1"]).stdout(writer))
        && output.metadata().is_ok_and(|info| info.len() > 0)
}

fn run_probe(command: &mut Command) -> bool {
    let Ok(mut probe) = command
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match probe.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = probe.kill();
                let _ = probe.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;

    #[test]
    fn nvenc_preset_reaches_worker_and_ffmpeg_with_stable_fallback() {
        for (value, expected) in [("1", Some(1)), ("7", Some(7)), ("0", None), ("8", None), ("bad", None)] {
            let options = VideoSettings::read(&format!("nvenc_preset={value}")).encoder_options;
            assert_eq!(options.nvenc.preset, expected);
            let mut child = Command::new("worker");
            configure_nvenc_worker(&mut child, options.nvenc);
            let env = child.get_envs().find(|(key, _)| *key == "PIULINK_CAPTURE_NVENC_PRESET")
                .unwrap().1;
            assert_eq!(env.map(|s| s.to_string_lossy().into_owned()), expected.map(|p| p.to_string()));
            let mut ffmpeg = Command::new("ffmpeg");
            assert!(Backend::Nvenc.configure(&mut ffmpeg, Codec::Avc, 3000, 30, 0, options));
            let args: Vec<_> = ffmpeg.get_args().collect();
            let preset = format!("p{}", expected.unwrap_or(2));
            assert!(args.windows(2).any(|pair| pair[0] == "-preset" && pair[1] == preset.as_str()));
        }
    }

    #[test]
    fn software_av1_requires_explicit_backend_and_mode() {
        for (configuration, expected_preset) in [
            ("", None),
            ("av1_mode=3", None),
            ("encoder=software", None),
            ("encoder=software\nav1_mode=1", None),
            ("encoder=software\nav1_mode=2", Some("11")),
            ("encoder=software\nav1_mode=3\nsw_preset=veryfast", Some("10")),
            ("encoder=software\nav1_mode=2\nsw_preset=unknown", Some("11")),
        ] {
            let options = VideoSettings::read(configuration).encoder_options;
            let mut command = Command::new("ffmpeg");
            assert_eq!(
                Backend::Software.configure(&mut command, Codec::Av1, 3000, 30, 0, options),
                expected_preset.is_some(),
            );
            let args: Vec<_> = command.get_args().collect();
            if let Some(preset) = expected_preset {
                assert!(args.windows(2).any(|p| p == ["-c:v", "libsvtav1"]));
                assert!(args.windows(2).any(|p| p == ["-preset", preset]));
                assert!(args.windows(2).any(|p| p == ["-bufsize", "100k"]));
            } else {
                assert!(args.is_empty());
            }
        }
    }

    #[test]
    fn passes_vendor_options_only_to_the_configured_backend_and_codec() {
        let options = VideoSettings::read(
            "amd_quality=quality\namd_usage=webcam\namd_rc=vbr_latency\namd_coder=ac\nqsv_preset=faster\nqsv_coder=vlc",
        ).encoder_options;
        let args = |backend: Backend, codec| {
            let mut command = Command::new("ffmpeg");
            assert!(backend.configure(&mut command, codec, 3000, 30, 0, options));
            command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        let has = |args: &[String], option, value| args.windows(2).any(|pair| pair == [option, value]);
        let amf = args(Backend::AmdVce, Codec::Avc);
        for (option, value) in [("-usage", "webcam"), ("-quality", "quality"), ("-rc", "vbr_latency"), ("-coder", "cabac")] {
            assert!(has(&amf, option, value));
        }
        let amf_hevc = args(Backend::AmdVce, Codec::Hevc);
        assert!(!amf_hevc.iter().any(|arg| arg == "-coder"));

        let qsv = args(Backend::QuickSync, Codec::Avc);
        assert!(has(&qsv, "-preset", "faster") && has(&qsv, "-cavlc", "1"));
        assert!(!qsv.iter().any(|arg| arg == "-quality"));
        let qsv_hevc = args(Backend::QuickSync, Codec::Hevc);
        assert!(!qsv_hevc.iter().any(|arg| arg == "-cavlc"));
    }
}
