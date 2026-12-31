// SPDX-License-Identifier: AGPL-3.0-or-later
//! P2-6 录制 MP4：把 H.264 Annex-B 帧写成 MP4 文件（`mp4` crate 的 `Mp4Writer`）。
//!
//! 控制端在画面循环里把解码后的 YUV 用 OpenH264 重编码为 Annex-B（`video::encode_frame`），
//! 再交给 [`Mp4Recorder::push_annexb`]：拆 NAL 单元 → 转 AVCC（4 字节大端长度前缀）→ `write_sample`。
//! 首个关键帧里取 SPS(7) / PPS(8) 填 `AvcConfig`。

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 「录制中」请求标志（画面窗口「录制」按钮置位，`run_controller_session` 每帧检查）。
static RECORD_REQUEST: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// 录制请求标志（全局单例；单窗口 UI）。
pub fn record_request() -> Arc<AtomicBool> {
    RECORD_REQUEST
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone()
}

/// 设置「录制中」请求（画面窗口「录制/停止录制」按钮调用）。
pub fn set_record_request(on: bool) {
    record_request().store(on, Ordering::SeqCst);
}

/// 当前是否请求录制。
pub fn is_record_requested() -> bool {
    record_request().load(Ordering::SeqCst)
}

/// 默认录制文件路径：系统临时目录 `sglink-record-<unix 秒>.mp4`。
pub fn default_record_path() -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("sglink-record-{secs}.mp4"))
}

/// 把一个 Annex-B 访问单元拆成 NAL 单元（去掉 `00 00 01` / `00 00 00 01` 起始码）。
pub fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                out.push(&data[s..i]);
            }
            i += 3;
            start = Some(i);
        } else if i + 4 <= data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            if let Some(s) = start {
                out.push(&data[s..i]);
            }
            i += 4;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start
        && s < data.len()
    {
        out.push(&data[s..]);
    }
    out
}

/// NAL 类型（H.264 `nal_unit_type`，取首字节低 5 位）。
pub fn nal_type(nalu: &[u8]) -> u8 {
    nalu.first().map_or(0, |b| b & 0x1f)
}

/// Annex-B → AVCC：每个 NAL 单元前加 4 字节大端长度。
pub fn annexb_to_avcc(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    for nalu in split_annexb(data) {
        if nalu.is_empty() {
            continue;
        }
        out.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
        out.extend_from_slice(nalu);
    }
    out
}

/// 从 Annex-B 访问单元里取 SPS(7) / PPS(8)（首个关键帧里会有）。
pub fn find_sps_pps(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut sps = None;
    let mut pps = None;
    for nalu in split_annexb(data) {
        match nal_type(nalu) {
            7 if sps.is_none() => sps = Some(nalu.to_vec()),
            8 if pps.is_none() => pps = Some(nalu.to_vec()),
            _ => {}
        }
    }
    Some((sps?, pps?))
}

/// 访问单元里是否含 IDR 帧（NAL 类型 5）——MP4 的 `is_sync`。
pub fn contains_idr(data: &[u8]) -> bool {
    split_annexb(data).iter().any(|nalu| nal_type(nalu) == 5)
}

/// MP4 录制器：H.264 Annex-B 帧 → MP4 文件（timescale 1000，样本时长 1000/fps）。
pub struct Mp4Recorder {
    writer: mp4::Mp4Writer<BufWriter<File>>,
    fps: u32,
    frames: u64,
    path: PathBuf,
}

impl Mp4Recorder {
    /// 创建录制文件并写入 MP4 头 + 一条 H.264 视频轨（SPS/PPS 取自首帧）。
    pub fn create(
        path: &Path,
        width: u16,
        height: u16,
        fps: u32,
        sps: &[u8],
        pps: &[u8],
    ) -> Result<Self, String> {
        let file = File::create(path).map_err(|error| format!("创建录制文件失败：{error}"))?;
        let config = mp4::Mp4Config {
            major_brand: "isom"
                .parse()
                .map_err(|error| format!("MP4 brand 非法：{error}"))?,
            minor_version: 512,
            compatible_brands: vec![
                "isom"
                    .parse()
                    .map_err(|error| format!("MP4 brand 非法：{error}"))?,
                "iso2"
                    .parse()
                    .map_err(|error| format!("MP4 brand 非法：{error}"))?,
                "avc1"
                    .parse()
                    .map_err(|error| format!("MP4 brand 非法：{error}"))?,
                "mp41"
                    .parse()
                    .map_err(|error| format!("MP4 brand 非法：{error}"))?,
            ],
            timescale: 1000,
        };
        let mut writer = mp4::Mp4Writer::write_start(BufWriter::new(file), &config)
            .map_err(|error| format!("写入 MP4 头失败：{error}"))?;
        let track = mp4::TrackConfig {
            track_type: mp4::TrackType::Video,
            timescale: 1000,
            language: "und".to_string(),
            media_conf: mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
                width,
                height,
                seq_param_set: sps.to_vec(),
                pic_param_set: pps.to_vec(),
            }),
        };
        writer
            .add_track(&track)
            .map_err(|error| format!("写入视频轨失败：{error}"))?;
        Ok(Self {
            writer,
            fps: fps.max(1),
            frames: 0,
            path: path.to_path_buf(),
        })
    }

    /// 追加一帧（Annex-B；`is_sync` = 关键帧/IDR）。
    pub fn push_annexb(&mut self, data: &[u8], is_sync: bool) -> Result<(), String> {
        let avcc = annexb_to_avcc(data);
        if avcc.is_empty() {
            return Ok(());
        }
        let duration = (1000 / self.fps.max(1)).max(1);
        let start_time = self.frames * u64::from(duration);
        let sample = mp4::Mp4Sample {
            start_time,
            duration,
            rendering_offset: 0,
            is_sync,
            bytes: bytes::Bytes::from(avcc),
        };
        self.writer
            .write_sample(1, &sample)
            .map_err(|error| format!("写入视频样本失败：{error}"))?;
        self.frames += 1;
        Ok(())
    }

    /// 已写入的帧数。
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// 录制文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 收尾：写 moov 并返回帧数。
    pub fn finish(mut self) -> Result<u64, String> {
        self.writer
            .write_end()
            .map_err(|error| format!("写入 MP4 结尾失败：{error}"))?;
        Ok(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小 Annex-B：SPS(7) + PPS(8) + IDR(5) + 非 IDR(1)。
    fn sample_annexb() -> Vec<u8> {
        let mut data = Vec::new();
        for nalu in [
            vec![0x67, 0x42, 0x00, 0x1e],
            vec![0x68, 0xce, 0x3c, 0x80],
            vec![0x65, 0x88, 0x84],
            vec![0x41, 0x9a, 0x01],
        ] {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(&nalu);
        }
        data
    }

    #[test]
    fn splits_annexb_and_converts_to_avcc() {
        let data = sample_annexb();
        let nalus = split_annexb(&data);
        assert_eq!(nalus.len(), 4);
        assert_eq!(nal_type(nalus[0]), 7);
        assert_eq!(nal_type(nalus[2]), 5);
        let avcc = annexb_to_avcc(&data);
        // 第一项：4 字节长度 4 + SPS
        assert_eq!(&avcc[..4], &4u32.to_be_bytes());
        assert_eq!(avcc[4], 0x67);
        let (sps, pps) = find_sps_pps(&data).expect("sps/pps");
        assert_eq!(nal_type(&sps), 7);
        assert_eq!(nal_type(&pps), 8);
        assert!(contains_idr(&data));
    }

    #[test]
    fn record_request_flag_roundtrips() {
        set_record_request(true);
        assert!(is_record_requested());
        set_record_request(false);
        assert!(!is_record_requested());
    }
}
