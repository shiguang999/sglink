// SPDX-License-Identifier: AGPL-3.0-or-later
//! 最小媒体轨封装（可选能力）：`TrackLocalStaticSample` 发送 Opus / H.264 编码样本。
//!
//! 只在 [`RtcConfig::data_channel_only`](crate::RtcConfig::data_channel_only) 为
//! `false`（[`RtcConfig::with_media(true)`](crate::RtcConfig::with_media)）时可用。
//! 本模块不负责采集与编解码：调用方把已编码的 Opus 包 / H.264 Annex-B 帧交给
//! [`SampleTrack::write_sample`]，webrtc-rs 负责 RTP 打包、序列号、时间戳与发送。
//!
//! 这是 S2 的**最小 smoke** 能力：同机回环下验证「样本 → RTP → 对端 TrackRemote
//! 收到 RTP 包」。未验证：浏览器互通、真实音视频文件、NACK/PLI 恢复、拥塞控制调参。

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rtc::media::Sample;
use rtc::media_stream::MediaStreamTrack;
use rtc::rtp_transceiver::PayloadType;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::rtp_transceiver::RtpSender;

use crate::peer::PeerError;

/// webrtc-rs `register_default_codecs()` 注册的 Opus payload type。
pub const OPUS_PAYLOAD_TYPE: PayloadType = 111;
/// webrtc-rs `register_default_codecs()` 注册的 H.264（packetization-mode=1,
/// profile-level-id=42001f）payload type。
pub const H264_PAYLOAD_TYPE: PayloadType = 102;

/// 构造与 webrtc-rs 默认 Opus 注册项一致的编解码参数。
pub(crate) fn opus_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "audio/opus".to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
            rtcp_feedback: Vec::new(),
        },
        payload_type: OPUS_PAYLOAD_TYPE,
    }
}

/// 构造与 webrtc-rs 默认 H.264 注册项一致的编解码参数（payload type 102）。
pub(crate) fn h264_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "video/H264".to_owned(),
            clock_rate: 90_000,
            channels: 0,
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"
                .to_owned(),
            rtcp_feedback: Vec::new(),
        },
        payload_type: H264_PAYLOAD_TYPE,
    }
}

/// 一个已绑定到 [`crate::RtcPeer`] 的 `TrackLocalStaticSample` 发送句柄。
///
/// 由 [`RtcPeer::add_opus_track`](crate::RtcPeer::add_opus_track) /
/// [`RtcPeer::add_h264_track`](crate::RtcPeer::add_h264_track) 创建；在协商完成
/// （`create_offer`/`accept_answer` 之后）才能 `write_sample`，否则返回
/// [`PeerError::Webrtc`]（track not bound）。
#[derive(Clone)]
pub struct SampleTrack {
    track: Arc<TrackLocalStaticSample>,
    /// 保留 sender 句柄，避免上层误以为可以提前释放；`RtpSender` 的 Drop 不会移除 track。
    _sender: Arc<dyn RtpSender>,
    ssrc: u32,
    payload_type: PayloadType,
    kind: RtpCodecKind,
}

impl fmt::Debug for SampleTrack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleTrack")
            .field("ssrc", &self.ssrc)
            .field("payload_type", &self.payload_type)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl SampleTrack {
    pub(crate) fn new(
        track: Arc<TrackLocalStaticSample>,
        sender: Arc<dyn RtpSender>,
        ssrc: u32,
        payload_type: PayloadType,
        kind: RtpCodecKind,
    ) -> Self {
        Self {
            track,
            _sender: sender,
            ssrc,
            payload_type,
            kind,
        }
    }

    /// 本轨使用的 SSRC。
    pub fn ssrc(&self) -> u32 {
        self.ssrc
    }

    /// 本轨使用的 RTP payload type（与 `register_default_codecs` 一致）。
    pub fn payload_type(&self) -> PayloadType {
        self.payload_type
    }

    /// 媒体类型（`Audio` / `Video`）。
    pub fn kind(&self) -> RtpCodecKind {
        self.kind
    }

    /// 写入一个已编码样本：`data` 为 Opus 包或 H.264 Annex-B 帧，`duration` 为该样本时长。
    ///
    /// webrtc-rs 会按 codec 的 packetizer 切成 RTP 包并发送。需要先完成协商
    /// （`TrackLocal` 已 bind）；否则返回错误。
    pub async fn write_sample(&self, data: &[u8], duration: Duration) -> Result<(), PeerError> {
        let mut sample = Sample::new(Instant::now());
        sample.data = data.to_vec().into();
        sample.duration = duration;
        self.track
            .write_sample(self.ssrc, self.payload_type, &sample, &[])
            .await?;
        Ok(())
    }
}

/// 生成一个进程内唯一的 SSRC（避免引入额外随机依赖；无需密码学随机）。
pub(crate) fn next_ssrc() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0x5100_0000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 按媒体类型构造 `MediaStreamTrack` 编码参数（单编码、单 SSRC）。
pub(crate) fn encoding_for(kind: RtpCodecKind, ssrc: u32) -> Option<RTCRtpEncodingParameters> {
    let codec = match kind {
        RtpCodecKind::Audio => opus_codec(),
        RtpCodecKind::Video => h264_codec(),
        _ => return None,
    };
    Some(RTCRtpEncodingParameters {
        rtp_coding_parameters: RTCRtpCodingParameters {
            ssrc: Some(ssrc),
            ..Default::default()
        },
        codec: codec.rtp_codec,
        active: true,
        ..Default::default()
    })
}

/// 构造媒体轨的 `MediaStreamTrack` 描述。
pub(crate) fn stream_track(
    kind: RtpCodecKind,
    label: &str,
    ssrc: u32,
    encoding: RTCRtpEncodingParameters,
) -> MediaStreamTrack {
    let kind_name = match kind {
        RtpCodecKind::Audio => "audio",
        RtpCodecKind::Video => "video",
        _ => "media",
    };
    MediaStreamTrack::new(
        format!("sglink-{kind_name}-stream"),
        format!("sglink-{kind_name}-{ssrc}"),
        label.to_owned(),
        kind,
        vec![encoding],
    )
}
