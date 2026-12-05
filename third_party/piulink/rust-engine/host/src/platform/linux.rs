use std::{
    env,
    process::{Child, Command, Stdio},
};

use anyhow::{Context, Result};

use super::{DisplayInfo, HostPlatformBackend, InputSink, VideoCaptureRequest, VideoCodec};

#[derive(Default)]
pub struct LinuxHostBackend;

struct LinuxX11Input {
    display: String,
}

impl InputSink for LinuxX11Input {
    fn mouse_move_rel(&mut self, dx: i16, dy: i16) {
        let _ = Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args(["mousemove_relative", "--", &dx.to_string(), &dy.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn mouse_move_abs(&mut self, x: i16, y: i16, _ref_w: i16, _ref_h: i16) {
        let _ = Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args(["mousemove", &x.max(0).to_string(), &y.max(0).to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn mouse_button(&mut self, down: bool, button: u8) {
        let xbtn = match button {
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "8",
            5 => "9",
            _ => "1",
        };
        let action = if down { "mousedown" } else { "mouseup" };
        let _ = Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args([action, xbtn])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn mouse_scroll(&mut self, clicks: i16) {
        let btn = if clicks >= 0 { "4" } else { "5" };
        let _ = Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args(["click", btn])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn key_event(&mut self, vk_code: u16, down: bool) {
        let keysym = match vk_code {
            0x08 => "BackSpace",
            0x09 => "Tab",
            0x0D => "Return",
            0x1B => "Escape",
            0x20 => "space",
            0x25 => "Left",
            0x26 => "Up",
            0x27 => "Right",
            0x28 => "Down",
            c if (0x30..=0x39).contains(&c) || (0x41..=0x5A).contains(&c) => {
                let ch = (c as u8 as char).to_ascii_lowercase().to_string();
                let action = if down { "keydown" } else { "keyup" };
                let _ = Command::new("xdotool")
                    .env("DISPLAY", &self.display)
                    .args([action, &ch])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                return;
            }
            _ => return,
        };
        let action = if down { "keydown" } else { "keyup" };
        let _ = Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args([action, keysym])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

impl HostPlatformBackend for LinuxHostBackend {
    fn os_name(&self) -> &'static str {
        "linux"
    }

    fn enumerate_displays(&self) -> Vec<DisplayInfo> {
        let display_env = env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
        if let Ok(out) = Command::new("xrandr")
            .env("DISPLAY", &display_env)
            .arg("--query")
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut list = Vec::new();
                for line in text.lines() {
                    if let Some((name, rest)) = line.split_once(" connected") {
                        let mut width = 1920u32;
                        let mut height = 1080u32;
                        for tok in rest.split_whitespace() {
                            if let Some((wh, _)) = tok.split_once('+') {
                                if let Some((w, h)) = wh.split_once('x') {
                                    if let (Ok(pw), Ok(ph)) = (w.parse(), h.parse()) {
                                        width = pw;
                                        height = ph;
                                        break;
                                    }
                                }
                            }
                        }
                        list.push(DisplayInfo {
                            id: name.trim().to_owned(),
                            name: name.trim().to_owned(),
                            width,
                            height,
                            refresh_hz: 60,
                        });
                    }
                }
                if !list.is_empty() {
                    return list;
                }
            }
        }
        vec![DisplayInfo {
            id: display_env,
            name: "Linux X11/Wayland Display".into(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
        }]
    }

    fn spawn_ffmpeg_annexb(&self, req: &VideoCaptureRequest) -> Result<Child> {
        let ffmpeg = env::var("PIULINK_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
        let display = env::var("DISPLAY").unwrap_or_else(|_| ":0.0".into());
        let preferred_enc = env::var("PIULINK_ENCODER").unwrap_or_default();
        let (encoder, muxer) = match req.codec {
            VideoCodec::Hevc => {
                let enc = if !preferred_enc.is_empty() {
                    preferred_enc.as_str()
                } else {
                    "libx265"
                };
                (enc.to_owned(), "hevc")
            }
            VideoCodec::H264 => {
                let enc = if !preferred_enc.is_empty() {
                    preferred_enc.as_str()
                } else {
                    "libx264"
                };
                (enc.to_owned(), "h264")
            }
        };

        let mut cmd = Command::new(ffmpeg);
        cmd.args([
            "-loglevel",
            "error",
            "-f",
            "x11grab",
            "-framerate",
            &req.fps.max(1).to_string(),
            "-video_size",
            &format!("{}x{}", req.width, req.height),
            "-i",
            &display,
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            &encoder,
            "-b:v",
            &format!("{}k", req.bitrate_kbps.max(500)),
            "-maxrate",
            &format!("{}k", req.bitrate_kbps.max(500)),
            "-bufsize",
            &format!("{}k", (req.bitrate_kbps / 2).max(250)),
            "-g",
            &(req.fps.max(30) * 2).to_string(),
        ]);
        if encoder == "libx264" || encoder == "libx265" {
            cmd.args(["-preset", "ultrafast", "-tune", "zerolatency"]);
        }
        cmd.args(["-f", muxer, "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        cmd.spawn().context("failed to spawn Linux FFmpeg capture/encoder")
    }

    fn open_input_sink(&self) -> Box<dyn InputSink> {
        let display = env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
        Box::new(LinuxX11Input { display })
    }
}
