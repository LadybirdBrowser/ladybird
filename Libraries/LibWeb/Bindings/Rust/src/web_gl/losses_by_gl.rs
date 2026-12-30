/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::{Duration, MonotonicTime};

/// The latest losses of one context. A page that runs GL out of memory does so again each time its context is restored,
/// so the third loss within the period only ends once the first is that long ago.
#[derive(Clone, Copy, Default)]
pub(crate) struct LossesByGL {
    last: Option<MonotonicTime>,
    second_to_last: Option<MonotonicTime>,
    third_to_last: Option<MonotonicTime>,
}

impl LossesByGL {
    const PERIOD: Duration = Duration::from_seconds(2 * 60);

    pub(crate) fn after_loss_at(self, now: MonotonicTime) -> Self {
        Self {
            last: Some(now),
            second_to_last: self.last,
            third_to_last: self.second_to_last,
        }
    }

    pub(crate) fn time_until_restoring(self, now: MonotonicTime) -> Duration {
        self.third_to_last.map_or(Duration::zero(), |loss| {
            (Self::PERIOD - (now - loss)).max(Duration::zero())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds(seconds * 1_000_000_000)
    }

    fn seconds_until_restoring(losses: &[i64]) -> i64 {
        let now = at(losses.last().copied().unwrap_or(0));
        losses
            .iter()
            .fold(LossesByGL::default(), |losses, &seconds| {
                losses.after_loss_at(at(seconds))
            })
            .time_until_restoring(now)
            .to_seconds()
    }

    #[test]
    fn the_third_loss_within_two_minutes_has_to_wait() {
        assert_eq!(seconds_until_restoring(&[]), 0);
        assert_eq!(seconds_until_restoring(&[10]), 0);
        assert_eq!(seconds_until_restoring(&[10, 11]), 0);
        assert_eq!(seconds_until_restoring(&[10, 11, 12]), 118);
        assert_eq!(seconds_until_restoring(&[10, 11, 129]), 1);
    }

    #[test]
    fn a_context_is_restored_at_once_again_after_the_wait() {
        assert_eq!(seconds_until_restoring(&[10, 11, 12, 131]), 0);
        assert_eq!(seconds_until_restoring(&[10, 11, 131, 251, 371]), 0);
    }
}
