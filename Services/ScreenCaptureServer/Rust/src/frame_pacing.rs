/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! When the frames that the system delivers go on to the reader of the stream.
//!
//! The system delivers a frame whenever the source changes on screen, up to the refresh rate of the display, and the
//! stream sends frames on at its own frame rate. A frame that arrives a little before it is due goes on as it arrives,
//! so that a rate that divides the refresh rate sends every frame that it should despite the jitter of delivery. A frame
//! that arrives earlier waits: a frame that arrives closer to when one is due takes its place, and without one it goes
//! on itself, a little late, so that the last frame of a source that stops changing is not lost.

use ak::time::{Duration, MonotonicTime};

#[derive(Default)]
pub struct FramePacer {
    next_frame_due_at: Option<MonotonicTime>,
    // Whether a frame waits to go on in place of the one that is due next.
    has_waiting_frame: bool,
}

impl FramePacer {
    /// When the frame that arrived at the time goes on, for a stream whose frames are the interval apart: as it arrived,
    /// or later, in which case a frame that arrives before then takes its place.
    pub fn send_time_of_frame_arriving_at(&mut self, arrived_at: MonotonicTime, interval: Duration) -> MonotonicTime {
        let early_or_late_by_at_most = Duration::from_nanoseconds(interval.to_nanoseconds().wrapping_div(4));
        let Some(mut due_at) = self.next_frame_due_at else {
            self.next_frame_due_at = Some(arrived_at + interval);
            return arrived_at;
        };
        if self.has_waiting_frame && due_at + early_or_late_by_at_most <= arrived_at {
            // The frame that waited went on, and the one after it is due an interval after it was.
            due_at += interval;
            self.has_waiting_frame = false;
        }
        if arrived_at + early_or_late_by_at_most < due_at {
            self.next_frame_due_at = Some(due_at);
            self.has_waiting_frame = true;
            return due_at + early_or_late_by_at_most;
        }
        self.has_waiting_frame = false;
        let next_due_at = due_at + interval;
        // A stream that fell behind does not make up for the frames it missed.
        self.next_frame_due_at = Some(if next_due_at <= arrived_at {
            arrived_at + interval
        } else {
            next_due_at
        });
        arrived_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: f64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds((milliseconds * 1_000_000.0).round() as i64)
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct SentFrame {
        arrived_at: f64,
        sent_at: MonotonicTime,
    }

    // The frames that go on of those that arrive at the times, as the service sends them: a frame waits until its
    // time, and one that arrives meanwhile takes its place, and goes on no later than it would have.
    fn sent_frames(pacer: &mut FramePacer, arrivals: &[f64], interval_in_milliseconds: f64) -> Vec<SentFrame> {
        let interval = Duration::from_seconds_f64(interval_in_milliseconds / 1000.0);
        let mut sent = Vec::new();
        let mut waiting: Option<SentFrame> = None;
        for &arrived_at in arrivals {
            if let Some(frame) = waiting.take_if(|frame| frame.sent_at <= at(arrived_at)) {
                sent.push(frame);
            }
            let mut sent_at = pacer.send_time_of_frame_arriving_at(at(arrived_at), interval);
            if let Some(replaced) = waiting.take() {
                sent_at = sent_at.min(replaced.sent_at);
            }
            let frame = SentFrame { arrived_at, sent_at };
            if sent_at <= at(arrived_at) {
                sent.push(frame);
            } else {
                waiting = Some(frame);
            }
        }
        sent.extend(waiting);
        sent
    }

    fn arrivals_of_sent_frames(pacer: &mut FramePacer, arrivals: &[f64], interval_in_milliseconds: f64) -> Vec<f64> {
        sent_frames(pacer, arrivals, interval_in_milliseconds)
            .iter()
            .map(|frame| frame.arrived_at)
            .collect()
    }

    fn arrivals_at(refresh_interval: f64, count: usize) -> Vec<f64> {
        (0..count).map(|index| index as f64 * refresh_interval).collect()
    }

    #[test]
    fn a_rate_that_divides_the_refresh_rate_sends_every_frame_due_as_it_arrives() {
        let arrivals = arrivals_at(1000.0 / 60.0, 13);
        let sent = sent_frames(&mut FramePacer::default(), &arrivals, 1000.0 / 30.0);
        assert_eq!(sent.len(), 7);
        assert!(sent.iter().all(|frame| frame.sent_at == at(frame.arrived_at)));
        assert_eq!(
            sent_frames(&mut FramePacer::default(), &arrivals, 1000.0 / 60.0).len(),
            13
        );
        assert_eq!(
            sent_frames(&mut FramePacer::default(), &arrivals, 1000.0 / 15.0).len(),
            4
        );
    }

    #[test]
    fn jitter_in_delivery_keeps_the_rate() {
        // Frames at 60 Hz, each up to 2 ms early or late, for a stream at 30 frames a second.
        let arrivals: Vec<f64> = (0..61)
            .map(|index| index as f64 * 1000.0 / 60.0 + if index % 3 == 0 { -2.0 } else { 2.0 })
            .collect();
        let sent = sent_frames(&mut FramePacer::default(), &arrivals, 1000.0 / 30.0);
        assert_eq!(sent.len(), 31);
    }

    #[test]
    fn a_rate_that_does_not_divide_the_refresh_rate_averages_out() {
        let arrivals = arrivals_at(1000.0 / 60.0, 600);
        let sent = sent_frames(&mut FramePacer::default(), &arrivals, 1000.0 / 24.0);
        assert!((239..=241).contains(&sent.len()), "sent {}", sent.len());
    }

    #[test]
    fn a_stream_that_falls_behind_does_not_make_up_for_missed_frames() {
        let mut pacer = FramePacer::default();
        // Nothing changes on screen for a second, after which frames arrive at 60 Hz again.
        let arrivals = [0.0, 1000.0, 1016.7, 1033.3, 1050.0, 1066.7];
        assert_eq!(
            arrivals_of_sent_frames(&mut pacer, &arrivals, 1000.0 / 30.0),
            vec![0.0, 1000.0, 1033.3, 1066.7]
        );
    }

    #[test]
    fn the_last_frame_of_a_source_that_stops_changing_goes_on_once_no_frame_takes_its_place() {
        let mut pacer = FramePacer::default();
        // The source changes twice within a frame of a stream at 25 frames a second, and then no more.
        assert_eq!(
            sent_frames(&mut pacer, &[0.0, 5.0, 10.0], 40.0),
            vec![
                SentFrame {
                    arrived_at: 0.0,
                    sent_at: at(0.0)
                },
                SentFrame {
                    arrived_at: 10.0,
                    sent_at: at(50.0)
                },
            ]
        );
    }

    #[test]
    fn a_frame_that_waited_counts_as_the_frame_that_was_due() {
        let mut pacer = FramePacer::default();
        let interval = 40.0;
        // The frame at 5 ms goes on at 50 ms, as none arrives around 40 ms. The frame at 55 ms is early for 80 ms, and
        // the one at 75 ms takes its place.
        assert_eq!(
            sent_frames(&mut pacer, &[0.0, 5.0, 55.0, 75.0], interval),
            vec![
                SentFrame {
                    arrived_at: 0.0,
                    sent_at: at(0.0)
                },
                SentFrame {
                    arrived_at: 5.0,
                    sent_at: at(50.0)
                },
                SentFrame {
                    arrived_at: 75.0,
                    sent_at: at(75.0)
                },
            ]
        );
    }
}
