/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::sinks::live_audio_sink::LiveAudioSink;
use ak::time::{Duration, MonotonicTime};
use std::cmp::max;
use std::sync::Mutex;

struct State {
    delay: Duration,
    period_started_at: Option<MonotonicTime>,
    needed_in_this_period: Duration,
    needed_in_the_last_period: Duration,
}

// How long after it was captured the live media of one playback plays, which is the same for all of its tracks, so that
// they stay in sync. It is as long as the audio needs that arrives latest: audio that isn't there when it is due is never
// heard, while a late picture is still shown. It grows as soon as audio arrives too late for it, and shrinks again once
// audio has kept arriving sooner for a while.
pub struct LivePlaybackDelay {
    state: Mutex<State>,
}

impl Default for LivePlaybackDelay {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                delay: Self::MINIMUM,
                period_started_at: None,
                needed_in_this_period: Self::MINIMUM,
                needed_in_the_last_period: Self::MINIMUM,
            }),
        }
    }
}

impl LivePlaybackDelay {
    pub const MINIMUM: Duration = Duration::from_milliseconds(150);
    // Audio that needs more than this follows a stall, and waiting for it would leave a conversation too far behind.
    pub const MAXIMUM: Duration = Duration::from_milliseconds(600);
    // Every change is heard, as a gap or a skip, so the delay changes in few big steps.
    pub const STEP: Duration = Duration::from_milliseconds(50);
    // The time audio takes from arriving to being ready for the output, which asks for it OUTPUT_LATENCY ahead.
    const TIME_THROUGH_THE_PIPELINE: Duration = Duration::from_milliseconds(30);
    pub const PERIOD: Duration = Duration::from_seconds(10);

    pub fn current(&self) -> Duration {
        self.state.lock().unwrap().delay
    }

    pub fn note_arrival_of_audio(&self, captured_at: MonotonicTime, arrived_at: MonotonicTime) {
        let mut state = self.state.lock().unwrap();
        let period_started_at = *state.period_started_at.get_or_insert(arrived_at);
        if arrived_at - period_started_at >= Self::PERIOD {
            state.period_started_at = Some(arrived_at);
            state.needed_in_the_last_period = std::mem::replace(&mut state.needed_in_this_period, Self::MINIMUM);
            state.delay = state.needed_in_the_last_period;
        }

        let needed = (arrived_at - captured_at) + LiveAudioSink::OUTPUT_LATENCY + Self::TIME_THROUGH_THE_PIPELINE;
        if needed > Self::MAXIMUM {
            return;
        }
        let mut delay = Self::MINIMUM;
        while delay < needed {
            delay += Self::STEP;
        }
        state.needed_in_this_period = max(state.needed_in_this_period, delay);
        state.delay = max(state.delay, delay);
    }
}

const _: () = assert!(LivePlaybackDelay::MINIMUM.to_nanoseconds() > LiveAudioSink::OUTPUT_LATENCY.to_nanoseconds());

#[cfg(test)]
mod tests {
    use super::*;

    const AUDIO_INTERVAL: Duration = Duration::from_milliseconds(20);

    fn milliseconds(milliseconds: i64) -> Duration {
        Duration::from_milliseconds(milliseconds)
    }

    // Returns when the audio after it arrives.
    fn receive_audio(
        delay: &LivePlaybackDelay,
        mut arrived_at: MonotonicTime,
        duration: Duration,
        lateness: Duration,
    ) -> MonotonicTime {
        let end = arrived_at + duration;
        while arrived_at < end {
            delay.note_arrival_of_audio(arrived_at - lateness, arrived_at);
            arrived_at = arrived_at + AUDIO_INTERVAL;
        }
        arrived_at
    }

    #[test]
    fn audio_that_arrives_in_time_leaves_the_delay_as_short_as_it_gets() {
        let delay = LivePlaybackDelay::default();
        receive_audio(
            &delay,
            MonotonicTime::now(),
            Duration::from_seconds(30),
            milliseconds(60),
        );
        assert_eq!(delay.current(), LivePlaybackDelay::MINIMUM);
    }

    #[test]
    fn late_audio_makes_the_delay_long_enough_for_it_at_once() {
        let delay = LivePlaybackDelay::default();
        let now = MonotonicTime::now();
        delay.note_arrival_of_audio(now - milliseconds(200), now);
        assert_eq!(delay.current(), milliseconds(300));
    }

    #[test]
    fn the_delay_shrinks_once_audio_has_arrived_sooner_for_a_whole_period() {
        let delay = LivePlaybackDelay::default();
        let now = receive_audio(&delay, MonotonicTime::now(), AUDIO_INTERVAL, milliseconds(200));
        let now = receive_audio(&delay, now, LivePlaybackDelay::PERIOD, milliseconds(20));
        assert_eq!(delay.current(), milliseconds(300));
        receive_audio(&delay, now, LivePlaybackDelay::PERIOD, milliseconds(20));
        assert_eq!(delay.current(), LivePlaybackDelay::MINIMUM);
    }

    #[test]
    fn audio_that_is_late_now_and_then_keeps_the_delay_long() {
        let delay = LivePlaybackDelay::default();
        let mut now = MonotonicTime::now();
        for _ in 0..10 {
            now = receive_audio(&delay, now, AUDIO_INTERVAL, milliseconds(200));
            assert_eq!(delay.current(), milliseconds(300));
            now = receive_audio(&delay, now, milliseconds(7000), milliseconds(20));
            assert_eq!(delay.current(), milliseconds(300));
        }
    }

    #[test]
    fn audio_that_follows_a_stall_is_not_waited_for() {
        let delay = LivePlaybackDelay::default();
        let now = MonotonicTime::now();
        delay.note_arrival_of_audio(now - Duration::from_seconds(3), now);
        assert_eq!(delay.current(), LivePlaybackDelay::MINIMUM);
    }
}
