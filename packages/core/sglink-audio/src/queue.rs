// SPDX-License-Identifier: AGPL-3.0-or-later
//! 20 ms 帧切分与有界 PCM 队列（溢出丢帧策略）。
//!
//! - [`FrameChunker`]：把 cpal 回调给出的**任意长度**输入样本，切成 `AudioConfig`
//!   对齐的整帧（默认 48 kHz / 20 ms 交错 PCM）；跨回调残留的样本留在内部缓冲。
//! - [`PcmQueue`]：播放侧的有界 PCM 缓冲（按 `AudioConfig` 整帧容量）；满了以后按
//!   [`OverflowPolicy`] 丢最旧（`DropOldest`，默认，保持低延迟）或丢最新
//!   （`DropNewest`）。队列本身是「有界抖动缓冲」的最小形态：只做容量与丢帧，
//!   不做自适应延迟 / 时间戳重排 / 丢包隐藏（见 README 限制）。
//!   入队要求整帧（`samples_per_frame_interleaved()` 的整数倍）；出队可样本级
//!   读取（任意外设回调大小）。
//!
//! 两者都是纯内存逻辑，不依赖 cpal，可离线单测。

use std::collections::VecDeque;

use crate::config::AudioConfig;
use crate::error::AudioError;

/// 队列溢出时的丢弃策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OverflowPolicy {
    /// 丢队列里最旧的帧（保留最新数据，低延迟；播放默认）。
    #[default]
    DropOldest,
    /// 丢新来的帧（保留已排队数据；采集通道满时的等价语义）。
    DropNewest,
}

/// 一次 `PcmQueue::push` 的结果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushReport {
    /// 实际入队的帧数。
    pub pushed_frames: usize,
    /// 因容量不足被丢弃的帧数：`DropOldest` 下包括被新帧挤掉的旧帧，`DropNewest`
    /// 下只包括被拒绝的新帧。`pushed_frames + dropped_frames` 可能大于本次输入帧数
    /// （挤掉旧帧时）。
    pub dropped_frames: usize,
}

/// [`PcmQueue`] 的累计统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueStats {
    /// 当前排队帧数。
    pub queued_frames: usize,
    /// 容量（帧）。
    pub capacity_frames: usize,
    /// 累计入队帧数。
    pub enqueued_frames: u64,
    /// 累计出队帧数（按整帧计；跨帧部分读取会在凑满一帧后计入）。
    pub dequeued_frames: u64,
    /// 累计因溢出丢弃的帧数。
    pub dropped_frames: u64,
}

/// 有界 PCM 队列：交错 `i16`、按 `AudioConfig` 的整帧（默认 20 ms）计容量。
///
/// 读取是样本级的（[`PcmQueue::pop`] 可以只取半帧），所以 cpal 输出回调的任意
/// buffer 大小都能直接对接；写入要求整帧（[`PcmQueue::push`]）。
///
/// `capacity_frames` 至少为 1；默认容量见 [`DEFAULT_QUEUE_CAPACITY_FRAMES`]。
#[derive(Debug)]
pub struct PcmQueue {
    frame_samples: usize,
    max_frames: usize,
    policy: OverflowPolicy,
    samples: VecDeque<i16>,
    enqueued_frames: u64,
    dequeued_samples: u64,
    dropped_frames: u64,
}

/// `PcmQueue` 的默认容量：20 帧 × 20 ms = 400 ms（可按需调整）。
pub const DEFAULT_QUEUE_CAPACITY_FRAMES: usize = 20;

impl PcmQueue {
    /// 按目标帧格式 `config` 与容量（帧数）创建队列。
    ///
    /// # Errors
    ///
    /// `config` 非法，或 `capacity_frames == 0`。
    pub fn new(
        config: AudioConfig,
        capacity_frames: usize,
        policy: OverflowPolicy,
    ) -> Result<Self, AudioError> {
        config.validate()?;
        if capacity_frames == 0 {
            return Err(AudioError::InvalidQueueCapacity(0));
        }
        Ok(Self {
            frame_samples: config.samples_per_frame_interleaved(),
            max_frames: capacity_frames,
            policy,
            samples: VecDeque::new(),
            enqueued_frames: 0,
            dequeued_samples: 0,
            dropped_frames: 0,
        })
    }

    /// 溢出策略。
    #[must_use]
    pub const fn policy(&self) -> OverflowPolicy {
        self.policy
    }

    /// 容量（帧）。
    #[must_use]
    pub const fn capacity_frames(&self) -> usize {
        self.max_frames
    }

    /// 当前排队整帧数（向下取整；可能残留不足一帧的已读余量不影响计数）。
    #[must_use]
    pub fn len_frames(&self) -> usize {
        self.samples.len() / self.frame_samples
    }

    /// 当前排队样本数（交错）。
    #[must_use]
    pub fn len_samples(&self) -> usize {
        self.samples.len()
    }

    /// 队列是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// 累计统计快照。
    #[must_use]
    pub fn stats(&self) -> QueueStats {
        QueueStats {
            queued_frames: self.len_frames(),
            capacity_frames: self.max_frames,
            enqueued_frames: self.enqueued_frames,
            dequeued_frames: self.dequeued_samples / self.frame_samples as u64,
            dropped_frames: self.dropped_frames,
        }
    }

    /// 入队交错 PCM（必须是 `AudioConfig` 整帧的整数倍：`samples_per_frame_interleaved()`）。
    ///
    /// - `DropOldest`：先丢队首整帧，直到能放下；若单次输入本身就超过容量，则只保留
    ///   输入**最新**的 `capacity_frames` 帧；
    /// - `DropNewest`：保留已排队内容，只接收能放下的输入前缀，其余丢弃。
    ///
    /// # Errors
    ///
    /// `samples.len()` 不是整帧的整数倍 → [`AudioError::InvalidFrameAlignment`]。
    pub fn push(&mut self, samples: &[i16]) -> Result<PushReport, AudioError> {
        let frame_samples = self.frame_samples;
        if !samples.len().is_multiple_of(frame_samples) {
            return Err(AudioError::InvalidFrameAlignment {
                len: samples.len(),
                frame_samples,
            });
        }
        let in_frames = samples.len() / frame_samples;
        if in_frames == 0 {
            return Ok(PushReport::default());
        }

        let report = match self.policy {
            OverflowPolicy::DropOldest => {
                let mut dropped = 0usize;
                let mut start_frame = 0usize;
                if in_frames > self.max_frames {
                    // 输入自身就超过容量：已有排队全部丢弃，输入只保留最新 cap 帧。
                    dropped += self.len_frames();
                    self.samples.clear();
                    start_frame = in_frames - self.max_frames;
                    dropped += start_frame;
                } else {
                    while self.len_frames() + in_frames > self.max_frames {
                        self.samples.drain(..frame_samples);
                        dropped += 1;
                    }
                }
                self.samples
                    .extend(samples[start_frame * frame_samples..].iter().copied());
                PushReport {
                    pushed_frames: in_frames - start_frame,
                    dropped_frames: dropped,
                }
            }
            OverflowPolicy::DropNewest => {
                let free = self.max_frames - self.len_frames();
                let keep = in_frames.min(free);
                self.samples
                    .extend(samples[..keep * frame_samples].iter().copied());
                PushReport {
                    pushed_frames: keep,
                    dropped_frames: in_frames - keep,
                }
            }
        };

        self.enqueued_frames += report.pushed_frames as u64;
        self.dropped_frames += report.dropped_frames as u64;
        Ok(report)
    }

    /// 出队最多 `out.len()` 个交错样本，返回实际写入的样本数。
    ///
    /// 允许跨帧边界读取（例如输出回调一次要 512 帧、而队列是 960 样本/帧）。
    #[must_use]
    pub fn pop(&mut self, out: &mut [i16]) -> usize {
        let take = out.len().min(self.samples.len());
        for slot in out.iter_mut().take(take) {
            if let Some(sample) = self.samples.pop_front() {
                *slot = sample;
            }
        }
        self.dequeued_samples += take as u64;
        take
    }

    /// 清空队列（不计入 dropped 统计；用于停止/重置）。
    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

/// 把任意长度的输入样本切成 `AudioConfig` 对齐的整帧（默认 48 kHz / 20 ms）。
///
/// 典型用法（采集回调）：
///
/// ```
/// use sglink_audio::{AudioConfig, FrameChunker};
///
/// let config = AudioConfig::mono(); // 48 kHz / 20 ms / 960 样本/帧
/// let mut chunker = FrameChunker::new(config).unwrap();
/// let mut frames = Vec::new();
/// chunker.push(&vec![0i16; 2_500], &mut frames); // 2500 = 2 帧 + 580 残留
/// assert_eq!(frames.len(), 2);
/// assert_eq!(chunker.pending_samples(), 580);
/// chunker.push(&vec![0i16; 380], &mut frames); // 580 + 380 = 960 → 再 1 帧
/// assert_eq!(frames.len(), 3);
/// assert_eq!(chunker.pending_samples(), 0);
/// ```
#[derive(Debug, Clone)]
pub struct FrameChunker {
    frame_samples: usize,
    pending: Vec<i16>,
}

impl FrameChunker {
    /// 按目标帧格式创建分帧器。
    ///
    /// # Errors
    ///
    /// `config` 非法时返回 [`AudioError`]。
    pub fn new(config: AudioConfig) -> Result<Self, AudioError> {
        config.validate()?;
        Ok(Self {
            frame_samples: config.samples_per_frame_interleaved(),
            pending: Vec::new(),
        })
    }

    /// 每帧交错样本数（48 kHz / 20 ms / 立体声 = 1920）。
    #[must_use]
    pub const fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    /// 当前残留（未凑满一帧）的样本数。
    #[must_use]
    pub fn pending_samples(&self) -> usize {
        self.pending.len()
    }

    /// 追加输入样本，把凑满的整帧依次追加到 `out`（保持输入顺序）。
    ///
    /// 不要求 `samples` 是整帧或声道对齐；残留会保留到下一次调用。
    pub fn push(&mut self, samples: &[i16], out: &mut Vec<Vec<i16>>) {
        self.pending.extend_from_slice(samples);
        while self.pending.len() >= self.frame_samples {
            let frame: Vec<i16> = self.pending.drain(..self.frame_samples).collect();
            out.push(frame);
        }
    }

    /// 取出未凑满一帧的残留样本（丢弃 / 结尾时使用）；为空返回 `None`。
    pub fn take_remainder(&mut self) -> Option<Vec<i16>> {
        if self.pending.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.pending))
        }
    }

    /// 清空残留。
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> AudioConfig {
        AudioConfig::mono() // 960 样本/帧
    }

    fn frame(tag: i16) -> Vec<i16> {
        vec![tag; 960]
    }

    #[test]
    fn drop_oldest_keeps_the_latest_frames() {
        let mut queue = PcmQueue::new(config(), 3, OverflowPolicy::DropOldest).unwrap();
        assert_eq!(
            queue.push(&frame(1)).unwrap(),
            PushReport {
                pushed_frames: 1,
                dropped_frames: 0
            }
        );
        assert_eq!(queue.push(&frame(2)).unwrap().pushed_frames, 1);
        assert_eq!(queue.push(&frame(3)).unwrap().pushed_frames, 1);
        let report = queue.push(&frame(4)).unwrap();
        assert_eq!(
            report,
            PushReport {
                pushed_frames: 1,
                dropped_frames: 1
            }
        );
        assert_eq!(queue.len_frames(), 3);

        let mut out = vec![0i16; 3 * 960];
        assert_eq!(queue.pop(&mut out), 3 * 960);
        assert_eq!(&out[..960], &frame(2)[..], "oldest frame 1 must be dropped");
        assert_eq!(&out[960..1920], &frame(3)[..]);
        assert_eq!(&out[1920..], &frame(4)[..]);

        let stats = queue.stats();
        assert_eq!(stats.enqueued_frames, 4);
        assert_eq!(stats.dropped_frames, 1);
        assert_eq!(stats.dequeued_frames, 3);
        assert_eq!(stats.queued_frames, 0);
    }

    #[test]
    fn drop_newest_keeps_the_earliest_frames() {
        let mut queue = PcmQueue::new(config(), 3, OverflowPolicy::DropNewest).unwrap();
        for tag in 1..=3 {
            queue.push(&frame(tag)).unwrap();
        }
        let report = queue.push(&frame(4)).unwrap();
        assert_eq!(
            report,
            PushReport {
                pushed_frames: 0,
                dropped_frames: 1
            }
        );
        assert_eq!(queue.len_frames(), 3);

        let mut out = vec![0i16; 3 * 960];
        let popped = queue.pop(&mut out);
        assert_eq!(popped, 3 * 960);
        assert_eq!(&out[..960], &frame(1)[..]);
        assert_eq!(&out[960..1920], &frame(2)[..]);
        assert_eq!(&out[1920..], &frame(3)[..]);
        assert_eq!(queue.stats().dropped_frames, 1);
    }

    #[test]
    fn oversized_push_is_truncated_by_policy() {
        // 单次推 5 帧、容量 2：
        // DropOldest → 保留输入最新的 2 帧（4、5）；
        // DropNewest → 保留输入最早的 2 帧（1、2）。
        let mut oldest = PcmQueue::new(config(), 2, OverflowPolicy::DropOldest).unwrap();
        let mut input = Vec::new();
        for tag in 1..=5 {
            input.extend_from_slice(&frame(tag));
        }
        let report = oldest.push(&input).unwrap();
        assert_eq!(
            report,
            PushReport {
                pushed_frames: 2,
                dropped_frames: 3
            }
        );
        let mut out = vec![0i16; 2 * 960];
        let popped = oldest.pop(&mut out);
        assert_eq!(popped, 2 * 960);
        assert_eq!(&out[..960], &frame(4)[..]);
        assert_eq!(&out[960..], &frame(5)[..]);

        let mut newest = PcmQueue::new(config(), 2, OverflowPolicy::DropNewest).unwrap();
        let report = newest.push(&input).unwrap();
        assert_eq!(
            report,
            PushReport {
                pushed_frames: 2,
                dropped_frames: 3
            }
        );
        let mut out = vec![0i16; 2 * 960];
        let popped = newest.pop(&mut out);
        assert_eq!(popped, 2 * 960);
        assert_eq!(&out[..960], &frame(1)[..]);
        assert_eq!(&out[960..], &frame(2)[..]);
    }

    #[test]
    fn partial_reads_span_frame_boundaries() {
        let cfg = AudioConfig::stereo(); // 1920 交错样本/帧
        let mut queue = PcmQueue::new(cfg, 4, OverflowPolicy::DropOldest).unwrap();
        let frame: Vec<i16> = (0..1920).map(|i| i as i16).collect();
        queue.push(&frame).unwrap();

        // 先读半帧（960 样本 = 480 帧），再读剩下的。
        let mut first = vec![0i16; 960];
        assert_eq!(queue.pop(&mut first), 960);
        assert_eq!(first, frame[..960]);
        let mut second = vec![0i16; 960];
        assert_eq!(queue.pop(&mut second), 960);
        assert_eq!(second, frame[960..]);
        assert!(queue.is_empty());
        let mut third = vec![0i16; 16];
        assert_eq!(queue.pop(&mut third), 0, "empty queue yields no samples");
        assert_eq!(queue.stats().dequeued_frames, 1);
    }

    #[test]
    fn push_rejects_misaligned_or_empty_capacity() {
        let mut queue =
            PcmQueue::new(AudioConfig::stereo(), 2, OverflowPolicy::DropOldest).unwrap();
        // 1920 交错样本/帧：3 个样本、以及「声道对齐但不足一帧」的 4 个样本都要拒绝。
        assert!(matches!(
            queue.push(&[1, 2, 3]),
            Err(AudioError::InvalidFrameAlignment {
                len: 3,
                frame_samples: 1920
            })
        ));
        assert!(matches!(
            queue.push(&[1, 2, 3, 4]),
            Err(AudioError::InvalidFrameAlignment {
                len: 4,
                frame_samples: 1920
            })
        ));
        // 空输入合法（无操作）。
        assert_eq!(queue.push(&[]).unwrap(), PushReport::default());
        assert!(matches!(
            PcmQueue::new(config(), 0, OverflowPolicy::DropOldest),
            Err(AudioError::InvalidQueueCapacity(0))
        ));
    }

    #[test]
    fn frame_chunker_splits_stream_into_exact_frames() {
        let mut chunker = FrameChunker::new(config()).unwrap();
        assert_eq!(chunker.frame_samples(), 960);

        let mut frames = Vec::new();
        chunker.push(&vec![7i16; 500], &mut frames);
        assert!(frames.is_empty());
        assert_eq!(chunker.pending_samples(), 500);

        // 再喂 1_500：500 + 1500 = 2000 → 2 帧（1920），残留 80。
        let mut input = vec![9i16; 1_500];
        input[0] = -5;
        chunker.push(&input, &mut frames);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), 960);
        assert_eq!(frames[0][..500], [7i16; 500]);
        assert_eq!(frames[0][500], -5);
        assert_eq!(frames[1], vec![9i16; 960]);
        assert_eq!(chunker.pending_samples(), 80);

        // 残留 80 + 880 = 960 → 恰好 1 帧，无残留。
        chunker.push(&vec![0i16; 880], &mut frames);
        assert_eq!(frames.len(), 3);
        assert_eq!(chunker.pending_samples(), 0);
        assert!(chunker.take_remainder().is_none());
    }

    #[test]
    fn frame_chunker_handles_half_frames_and_remainder() {
        let mut chunker = FrameChunker::new(AudioConfig::stereo()).unwrap();
        assert_eq!(chunker.frame_samples(), 1920);

        let mut frames = Vec::new();
        // 一次 960 样本 = 半帧（480 个立体声帧），不能产出整帧。
        chunker.push(&vec![3i16; 960], &mut frames);
        assert!(frames.is_empty());
        chunker.push(&vec![4i16; 960], &mut frames);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0][..960], [3i16; 960]);
        assert_eq!(frames[0][960..], [4i16; 960]);

        // 残留可通过 take_remainder 取回。
        chunker.push(&vec![5i16; 123], &mut frames);
        let remainder = chunker.take_remainder().expect("non-empty remainder");
        assert_eq!(remainder.len(), 123);
        assert_eq!(chunker.pending_samples(), 0);

        assert!(matches!(
            FrameChunker::new(AudioConfig::new(44_100, 2, 20)),
            Err(AudioError::UnsupportedSampleRate(44_100))
        ));
    }

    #[test]
    fn queue_drop_reports_are_consistent_over_many_pushes() {
        // 模拟抖动：随机（确定性 LCG）大小/节奏地 push，容量 8 帧；
        // 无论怎么丢，队列长度始终 <= 容量，且 enqueued = queued + dequeued + dropped。
        let mut queue = PcmQueue::new(config(), 8, OverflowPolicy::DropOldest).unwrap();
        let mut state = 0x1234_5678u32;
        let mut pushed_total = 0u64;
        for round in 0..200 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let frames = (state % 4) as usize + 1; // 1..=4 帧
            let mut input = vec![0i16; frames * 960];
            for (i, sample) in input.iter_mut().enumerate() {
                *sample = ((round * 7 + i) % 300) as i16;
            }
            let report = queue.push(&input).unwrap();
            pushed_total += report.pushed_frames as u64;
            assert!(queue.len_frames() <= 8, "capacity exceeded");
            assert!(
                report.pushed_frames <= frames,
                "cannot push more frames than supplied (round {round})"
            );
            assert!(
                report.pushed_frames + report.dropped_frames >= frames,
                "every supplied frame must be pushed or dropped (round {round})"
            );
            let mut drain = vec![0i16; if round % 3 == 0 { 960 } else { 0 }];
            let _ = queue.pop(&mut drain);
            assert!(queue.len_frames() <= 8);
        }
        let stats = queue.stats();
        assert_eq!(stats.enqueued_frames, pushed_total);
        assert_eq!(
            stats.enqueued_frames,
            stats.queued_frames as u64 + stats.dequeued_frames + stats.dropped_frames
        );
        assert!(stats.dropped_frames > 0, "test must exercise overflow");
    }
}
