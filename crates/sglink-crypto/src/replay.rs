// SPDX-License-Identifier: AGPL-3.0-or-later
//! 重放防护：64 位滑动窗口。
//!
//! # 为什么需要
//!
//! QUIC 层已有重放防护，但那是**链路级**的。中继是 QUIC 连接的一端，它可以把
//! 一条加密消息重复投递——密文仍能通过 QUIC 检查（新包号），因此应用层必须
//! 自己拦。这是 PRD AC-7「重放攻击」的直接对策。
//!
//! # 算法
//!
//! 维护「已见的最大计数器」与一个 64 位位图：
//! * 计数器 > max：正常，左移窗口，记录；
//! * `max - 63 <= counter <= max`：查位图，已置位则拒绝；
//! * 计数器 < `max - 63`：太旧，无法判断，**拒绝**（保守策略）。
//!
//! 拒绝过旧的而不是接受它，是因为接受会打开「无限重放」的口子；而正常网络
//! 抖动不会让消息落后 64 条以上——如果真的落后，说明对端或链路有问题。

/// 重放错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ReplayError {
    /// 这个计数器已经处理过。
    #[error("message {0} was already delivered (replay)")]
    Replayed(u64),
    /// 计数器太旧，超出窗口。
    #[error("message {0} is older than the replay window")]
    TooOld(u64),
}

/// 64 位滑动重放窗口。
#[derive(Debug, Clone)]
pub struct ReplayWindow {
    /// 见过的最大计数器。
    max: u64,
    /// 位图：第 0 位对应 `max`，第 k 位对应 `max - k`。
    seen: u64,
    /// 是否已处理过任何消息。
    started: bool,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayWindow {
    /// 窗口宽度（位图位数）。
    pub const WIDTH: u64 = 64;

    /// 新建空窗口。
    pub fn new() -> Self {
        Self { max: 0, seen: 0, started: false }
    }

    /// 检查并记录一个计数器。
    ///
    /// 通过返回 `Ok(())`；重放或过旧返回 `Err`，且**不改变窗口状态**。
    pub fn check_and_record(&mut self, counter: u64) -> Result<(), ReplayError> {
        if !self.started {
            self.started = true;
            self.max = counter;
            self.seen = 1;
            return Ok(());
        }

        if counter > self.max {
            let shift = counter - self.max;
            self.seen = if shift >= Self::WIDTH {
                // 跳得太远：整个窗口都过期了，只记录新的一条。
                1
            } else {
                (self.seen << shift) | 1
            };
            self.max = counter;
            return Ok(());
        }

        let age = self.max - counter;
        if age >= Self::WIDTH {
            return Err(ReplayError::TooOld(counter));
        }
        let bit = 1u64 << age;
        if self.seen & bit != 0 {
            return Err(ReplayError::Replayed(counter));
        }
        self.seen |= bit;
        Ok(())
    }

    /// 已见过的最大计数器（`None` 表示还没收到任何消息）。
    pub fn max_seen(&self) -> Option<u64> {
        self.started.then_some(self.max)
    }

    /// 清空窗口（会话重连后调用）。
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_order_messages_pass() {
        let mut w = ReplayWindow::new();
        for i in 0..1000u64 {
            assert!(w.check_and_record(i).is_ok(), "message {i} should pass");
        }
        assert_eq!(w.max_seen(), Some(999));
    }

    #[test]
    fn exact_replay_is_rejected() {
        let mut w = ReplayWindow::new();
        w.check_and_record(0).unwrap();
        assert_eq!(w.check_and_record(0), Err(ReplayError::Replayed(0)));
    }

    #[test]
    fn replay_of_recent_messages_is_rejected() {
        let mut w = ReplayWindow::new();
        for i in 0..10u64 {
            w.check_and_record(i).unwrap();
        }
        for i in 0..10u64 {
            assert_eq!(w.check_and_record(i), Err(ReplayError::Replayed(i)));
        }
    }

    #[test]
    fn out_of_order_within_window_is_accepted_once() {
        let mut w = ReplayWindow::new();
        w.check_and_record(100).unwrap();
        // 100 之前的 40 条仍在窗口内。
        assert!(w.check_and_record(60).is_ok());
        assert_eq!(w.check_and_record(60), Err(ReplayError::Replayed(60)));
        assert!(w.check_and_record(99).is_ok());
        assert!(w.check_and_record(61).is_ok());
    }

    #[test]
    fn too_old_messages_are_rejected() {
        let mut w = ReplayWindow::new();
        w.check_and_record(1000).unwrap();
        assert_eq!(w.check_and_record(900), Err(ReplayError::TooOld(900)));
        // 恰好在窗口边界外。
        assert_eq!(w.check_and_record(1000 - 64), Err(ReplayError::TooOld(936)));
        // 恰好在窗口边界内。
        assert!(w.check_and_record(1000 - 63).is_ok());
    }

    #[test]
    fn large_jump_resets_the_window() {
        let mut w = ReplayWindow::new();
        w.check_and_record(5).unwrap();
        // 跳到很远：之前的全部过期。
        w.check_and_record(100_000).unwrap();
        assert_eq!(w.check_and_record(5), Err(ReplayError::TooOld(5)));
        assert_eq!(w.max_seen(), Some(100_000));
        // 新窗口内仍能正常接收乱序。
        assert!(w.check_and_record(99_999).is_ok());
    }

    #[test]
    fn failed_check_does_not_mutate_state() {
        let mut w = ReplayWindow::new();
        w.check_and_record(10).unwrap();
        // 尝试重放 10，失败后窗口状态不应改变。
        assert!(w.check_and_record(10).is_err());
        assert_eq!(w.max_seen(), Some(10));
        // 正常的新消息仍然通过。
        assert!(w.check_and_record(11).is_ok());
    }

    #[test]
    fn duplicate_after_jump_is_rejected() {
        let mut w = ReplayWindow::new();
        w.check_and_record(0).unwrap();
        w.check_and_record(200).unwrap();
        assert_eq!(w.check_and_record(200), Err(ReplayError::Replayed(200)));
        assert_eq!(w.check_and_record(0), Err(ReplayError::TooOld(0)));
    }

    #[test]
    fn reset_clears_history() {
        let mut w = ReplayWindow::new();
        w.check_and_record(50).unwrap();
        assert!(w.check_and_record(50).is_err());
        w.reset();
        assert_eq!(w.max_seen(), None);
        assert!(w.check_and_record(50).is_ok());
    }

    #[test]
    fn fuzz_random_sequences_never_accept_a_duplicate() {
        // 用确定性 PRNG 生成乱序序列，检查「已接受过的计数器绝不再次被接受」。
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut w = ReplayWindow::new();
        let mut accepted = std::collections::HashSet::new();
        let mut highest = 0u64;
        for _ in 0..10_000 {
            // 主要在当前窗口附近游走，偶尔跳远。
            let counter = if next() % 20 == 0 {
                highest + next() % 500
            } else {
                highest.saturating_sub(next() % 70)
            };
            highest = highest.max(counter);
            match w.check_and_record(counter) {
                Ok(()) => {
                    assert!(
                        accepted.insert(counter),
                        "counter {counter} was accepted twice"
                    );
                }
                Err(_) => {}
            }
        }
    }
}
