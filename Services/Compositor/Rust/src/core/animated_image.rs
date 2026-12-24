/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A multi-frame image that advances by the clock, whatever the page's main thread is doing. The frames come straight from
//! the image decoder of the page's process, a few at a time.

use ak::time::{Duration, MonotonicTime};

/// How many frames the decoder is asked for at a time.
pub const FRAMES_PER_REQUEST: u32 = 4;
const MAX_FRAMES_HELD: usize = 8;
/// An image whose frames a decoder was lost over this many times may be what it cannot take, so no other is asked.
const MAX_LOST_REQUESTS: u32 = 5;
const IDLE_TIME_BEFORE_LETTING_GO: Duration = Duration::from_seconds(5);

struct HeldFrame<Frame> {
    index: u32,
    frame: Frame,
    reduction_denominator: u8,
}

#[derive(Clone, Copy)]
struct TimelinePosition {
    loops_completed: u64,
    frame_index: u32,
    /// When the frame ends, since the start of its loop.
    frame_end_in_milliseconds: u64,
    has_finished: bool,
}

#[derive(Clone, Copy)]
struct FrameRequest {
    start_frame_index: u32,
    reduction_denominator: u8,
}

pub struct AnimatedImage<Frame> {
    frame_durations_in_milliseconds: Vec<u32>,
    loop_duration_in_milliseconds: u64,
    /// How often the image moves through all of its frames, or 0 for one that goes on forever.
    loop_count: u32,
    /// Without it, the image stays on the frame it shows.
    start_time: Option<MonotonicTime>,
    out_of_view_since: Option<MonotonicTime>,

    /// In the order they came.
    held_frames: Vec<HeldFrame<Frame>>,
    request: Option<FrameRequest>,
    lost_requests: u32,
    earliest_next_request_time: Option<MonotonicTime>,

    wanted_reduction_denominator: u8,
    shown_frame_index: u32,
    shown_reduction_denominator: u8,
}

impl<Frame: Clone> AnimatedImage<Frame> {
    pub fn new(
        first_frame: Frame,
        mut frame_durations_in_milliseconds: Vec<u32>,
        loop_count: u32,
        start_time: Option<MonotonicTime>,
    ) -> Self {
        assert!(!frame_durations_in_milliseconds.is_empty());
        for duration in &mut frame_durations_in_milliseconds {
            if *duration <= 10 {
                *duration = 100;
            }
        }
        let mut image = Self {
            loop_duration_in_milliseconds: frame_durations_in_milliseconds.iter().copied().map(u64::from).sum(),
            frame_durations_in_milliseconds,
            loop_count,
            start_time: None,
            out_of_view_since: None,
            held_frames: vec![HeldFrame {
                index: 0,
                frame: first_frame,
                reduction_denominator: 1,
            }],
            request: None,
            lost_requests: 0,
            earliest_next_request_time: None,
            wanted_reduction_denominator: 1,
            shown_frame_index: 0,
            shown_reduction_denominator: 1,
        };
        image.set_start_time(start_time);
        // The image has yet to come into view, where it starts with its first frame.
        image.out_of_view_since = image.start_time;
        image
    }

    fn frame_count(&self) -> u32 {
        self.frame_durations_in_milliseconds.len() as u32
    }

    /// Has the image move through its frames from the time on, or stay on the frame it shows if there is none.
    pub fn set_start_time(&mut self, start_time: Option<MonotonicTime>) {
        // The time comes from the page's process, which may tell one that is yet to come.
        self.start_time = start_time.map(|time| time.min(MonotonicTime::now()));
    }

    fn position_at(&self, start_time: MonotonicTime, now: MonotonicTime) -> TimelinePosition {
        let time = self.out_of_view_since.map_or(now, |since| since.min(now));
        let elapsed_in_milliseconds = (time - start_time).to_milliseconds().max(0) as u64;
        let loops_completed = elapsed_in_milliseconds / self.loop_duration_in_milliseconds;
        if self.loop_count > 0 && loops_completed >= u64::from(self.loop_count) {
            return TimelinePosition {
                loops_completed: self.loop_count.into(),
                frame_index: self.frame_count() - 1,
                frame_end_in_milliseconds: self.loop_duration_in_milliseconds,
                has_finished: true,
            };
        }

        let time_in_loop = elapsed_in_milliseconds % self.loop_duration_in_milliseconds;
        let mut frame_end_in_milliseconds = 0;
        let frame_index = self.frame_durations_in_milliseconds.iter().position(|&duration| {
            frame_end_in_milliseconds += u64::from(duration);
            time_in_loop < frame_end_in_milliseconds
        });
        TimelinePosition {
            loops_completed,
            frame_index: frame_index.expect("a time in the loop is in one of its frames") as u32,
            frame_end_in_milliseconds,
            has_finished: false,
        }
    }

    /// Whether the image still has frames to move through.
    pub fn is_animating(&self, now: MonotonicTime) -> bool {
        self.start_time
            .is_some_and(|start_time| !self.position_at(start_time, now).has_finished)
    }

    pub fn frame_index_at(&self, now: MonotonicTime) -> u32 {
        self.start_time.map_or(self.shown_frame_index, |start_time| {
            self.position_at(start_time, now).frame_index
        })
    }

    pub fn loops_completed_at(&self, now: MonotonicTime) -> u32 {
        self.start_time
            .map_or(0, |start_time| self.position_at(start_time, now).loops_completed as u32)
    }

    /// When the image is to be updated next, unless frames arrive before.
    pub fn next_update_time(&self, now: MonotonicTime) -> Option<MonotonicTime> {
        let position = self
            .start_time
            .map(|start_time| (start_time, self.position_at(start_time, now)));
        if let Some((start_time, position)) = position
            && !position.has_finished
        {
            let elapsed_in_milliseconds =
                position.loops_completed * self.loop_duration_in_milliseconds + position.frame_end_in_milliseconds;
            return Some(start_time + Duration::from_milliseconds(elapsed_in_milliseconds as i64));
        }
        self.earliest_next_request_time.filter(|&time| time > now)
    }

    pub fn shown_frame_index(&self) -> u32 {
        self.shown_frame_index
    }

    /// The reduction that the frame the image shows was decoded at.
    pub fn shown_reduction_denominator(&self) -> u8 {
        self.shown_reduction_denominator
    }

    /// The reduction of the image's size at which its frames have a pixel for each that it is drawn on. An image that is
    /// drawn larger than before shows the frames it has until it gets those with more detail.
    pub fn set_wanted_reduction_denominator(&mut self, denominator: u8) {
        self.wanted_reduction_denominator = denominator;
    }

    /// How far before the target frame a frame is, going round the loop.
    fn frames_behind(&self, frame_index: u32, target_frame_index: u32) -> u32 {
        (target_frame_index + self.frame_count() - frame_index) % self.frame_count()
    }

    fn has_frame(&self, index: u32, coarsest_reduction_denominator: u8) -> bool {
        self.held_frames
            .iter()
            .any(|held| held.index == index && held.reduction_denominator <= coarsest_reduction_denominator)
    }

    /// Moves to the frame for the time, or as near it as the frames that have arrived allow. Gives the frame if the image now
    /// shows another one.
    pub fn advance_to(&mut self, now: MonotonicTime) -> Option<Frame> {
        let target_frame_index = self.frame_index_at(now);

        // A decoder that falls behind must not stop the image: take the newest frame that has arrived.
        let mut best = None;
        let mut fewest_frames_behind = self.frames_behind(self.shown_frame_index, target_frame_index);
        let mut reduction_denominator = self.shown_reduction_denominator;
        for held in &self.held_frames {
            let frames_behind = self.frames_behind(held.index, target_frame_index);
            let has_wanted_detail = reduction_denominator > self.wanted_reduction_denominator
                && held.reduction_denominator < reduction_denominator;
            if frames_behind < fewest_frames_behind || (frames_behind == fewest_frames_behind && has_wanted_detail) {
                fewest_frames_behind = frames_behind;
                reduction_denominator = held.reduction_denominator;
                best = Some(held);
            }
        }
        let best = best?;
        self.shown_frame_index = best.index;
        self.shown_reduction_denominator = best.reduction_denominator;
        Some(best.frame.clone())
    }

    /// Whether the image stays on the frame it shows.
    pub fn has_nothing_more_to_show(&self, now: MonotonicTime) -> bool {
        !self.is_animating(now)
            && self.shown_frame_index == self.frame_index_at(now)
            && self.shown_reduction_denominator <= self.wanted_reduction_denominator
    }

    /// The first of the frames to ask the decoder for next, if any.
    pub fn next_frames_to_request(&self, now: MonotonicTime) -> Option<u32> {
        if self.request.is_some()
            || self.lost_requests == MAX_LOST_REQUESTS
            || self.earliest_next_request_time.is_some_and(|time| now < time)
        {
            return None;
        }

        let target_frame_index = self.frame_index_at(now);

        // An animation that is to get other frames anyway gets those in more detail. To get the ones it has again, the decoder
        // would have to start over.
        let keeps_its_frames = self.frame_count() as usize <= MAX_FRAMES_HELD || !self.is_animating(now);
        let coarsest_reduction_denominator = if keeps_its_frames {
            self.wanted_reduction_denominator
        } else {
            u8::MAX
        };

        let frames_ahead = (1..=MAX_FRAMES_HELD as u32)
            .take_while(|offset| {
                let index = (target_frame_index + offset) % self.frame_count();
                self.has_frame(index, coarsest_reduction_denominator)
            })
            .count() as u32;

        let shows_target_frame = target_frame_index == self.shown_frame_index
            && self.shown_reduction_denominator <= coarsest_reduction_denominator;
        if !shows_target_frame && !self.has_frame(target_frame_index, coarsest_reduction_denominator) {
            return Some(target_frame_index);
        }
        // Ask for more once fewer frames than half of those it can hold are left, which gives the decoder time to answer.
        (frames_ahead < FRAMES_PER_REQUEST).then(|| (target_frame_index + frames_ahead + 1) % self.frame_count())
    }

    /// The frames come at the reduction that is wanted now.
    pub fn did_request_frames(&mut self, start_frame_index: u32) {
        self.request = Some(FrameRequest {
            start_frame_index,
            reduction_denominator: self.wanted_reduction_denominator,
        });
    }

    /// Whether the image has every frame in the detail it wants, and so no more use for the decoder.
    pub fn has_all_frames(&self) -> bool {
        self.frame_count() as usize <= MAX_FRAMES_HELD
            && (0..self.frame_count()).all(|index| self.has_frame(index, self.wanted_reduction_denominator))
    }

    /// Lets go of the frames, and of what the decoder was asked for. The image goes on showing the one it shows.
    pub fn let_go_of_frames(&mut self) {
        self.held_frames.clear();
        self.request = None;
    }

    pub fn came_into_view(&mut self, now: MonotonicTime) {
        // The image goes on from the frame it is at. The decoder would have to decode all frames that it missed to get to the
        // one for the time.
        if let (Some(since), Some(start_time)) = (self.out_of_view_since.take(), &mut self.start_time) {
            *start_time += now - since.max(*start_time);
        }
    }

    /// An image out of view pauses, and keeps its frames until the time, in case it comes into view again soon.
    pub fn time_to_let_go_while_out_of_view(&mut self, now: MonotonicTime) -> MonotonicTime {
        *self.out_of_view_since.get_or_insert(now) + IDLE_TIME_BEFORE_LETTING_GO
    }

    /// Takes the frames that the decoder was asked for, of which there are none if it could not decode them. Leaves out one that
    /// `has_right_size` tells is not of this image at the reduction asked for. Answers whether any of them is one the image did
    /// not have.
    pub fn receive_frames(
        &mut self,
        frames: impl IntoIterator<Item = Frame>,
        has_right_size: impl Fn(&Frame, u8) -> bool,
    ) -> bool {
        let Some(request) = self.request.take() else {
            return false;
        };
        let mut received_new_frame = false;
        for (index, frame) in (request.start_frame_index..self.frame_count()).zip(frames) {
            let reduction_denominator = request.reduction_denominator;
            if !has_right_size(&frame, reduction_denominator) {
                ak::dbgln!("Compositor: Dropping an animated image frame of the wrong size");
                continue;
            }
            if self.has_frame(index, reduction_denominator) {
                continue;
            }
            self.held_frames.retain(|held| held.index != index);
            if self.held_frames.len() == MAX_FRAMES_HELD {
                self.held_frames.remove(0);
            }
            self.held_frames.push(HeldFrame {
                index,
                frame,
                reduction_denominator,
            });
            received_new_frame = true;
        }
        received_new_frame
    }

    /// The decoder is gone, and with it the frames it was asked for, which another one may give.
    pub fn lose_decoder(&mut self, now: MonotonicTime) {
        if self.request.take().is_none() {
            return;
        }
        if self.lost_requests > 0 {
            self.earliest_next_request_time = Some(now + Duration::from_seconds(1 << (self.lost_requests - 1)));
        }
        self.lost_requests += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn milliseconds(milliseconds: i64) -> Duration {
        Duration::from_milliseconds(milliseconds)
    }

    /// An image in view, whose frames are the numbers they have.
    fn image_with_frames(durations: &[u32], loop_count: u32, start: MonotonicTime) -> AnimatedImage<u32> {
        let mut image = AnimatedImage::new(0, durations.to_vec(), loop_count, Some(start));
        image.came_into_view(start);
        image
    }

    fn answer_request(image: &mut AnimatedImage<u32>, now: MonotonicTime) -> Option<u32> {
        let start = image.next_frames_to_request(now)?;
        image.did_request_frames(start);
        assert!(image.receive_frames(start..start + FRAMES_PER_REQUEST, |_, _| true));
        Some(start)
    }

    #[test]
    fn short_frame_delays_in_a_mixed_animation() {
        let start = MonotonicTime::now();
        let image = image_with_frames(&[0, 1, 5, 10, 11, 20, 70], 0, start);

        let frame_ends = [100, 200, 300, 400, 411, 431, 501];
        for (index, frame_end) in frame_ends.into_iter().enumerate() {
            let end = start + milliseconds(frame_end);
            let before = end - milliseconds(1);
            assert_eq!(image.frame_index_at(before), index as u32);
            assert_eq!(image.next_update_time(before), Some(end));
            assert_eq!(image.frame_index_at(end), (index as u32 + 1) % frame_ends.len() as u32);
        }
        assert_eq!(image.loops_completed_at(start + milliseconds(1002)), 2);
    }

    #[test]
    fn stops_on_the_last_frame_after_its_loops() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 3], 2, start);
        assert_eq!(answer_request(&mut image, start), Some(1));
        let end = start + milliseconds(600);
        assert!(image.is_animating(end - milliseconds(1)));
        assert!(!image.is_animating(end));
        assert_eq!(image.advance_to(end), Some(2));
        assert!(image.has_nothing_more_to_show(end));
        assert_eq!(image.next_update_time(end), None);
        assert!(image.has_all_frames());
    }

    #[test]
    fn asks_for_frames_ahead_of_the_one_for_the_time() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 20], 0, start);
        assert_eq!(answer_request(&mut image, start), Some(1));
        assert_eq!(image.next_frames_to_request(start), None);

        let now = start + milliseconds(150);
        assert_eq!(image.advance_to(now), Some(1));
        assert_eq!(image.advance_to(now), None);
        assert_eq!(answer_request(&mut image, now), Some(5));

        // A decoder that fell behind leaves the newest frame that arrived, and is asked for the one for the time.
        let now = start + milliseconds(1250);
        assert_eq!(image.advance_to(now), Some(8));
        assert_eq!(image.next_frames_to_request(now), Some(12));
    }

    #[test]
    fn pauses_out_of_view() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 20], 0, start);
        let left_view = start + milliseconds(150);
        assert_eq!(
            image.time_to_let_go_while_out_of_view(left_view),
            left_view + IDLE_TIME_BEFORE_LETTING_GO
        );
        let back_in_view = left_view + milliseconds(10_000);
        assert_eq!(image.frame_index_at(back_in_view), 1);
        image.came_into_view(back_in_view);
        assert_eq!(image.frame_index_at(back_in_view + milliseconds(49)), 1);
        assert_eq!(image.frame_index_at(back_in_view + milliseconds(50)), 2);
    }

    #[test]
    fn wants_its_frames_again_in_more_detail() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 3], 0, start);
        image.set_wanted_reduction_denominator(4);
        assert_eq!(answer_request(&mut image, start), Some(1));
        assert!(image.has_all_frames());

        image.set_wanted_reduction_denominator(2);
        let now = start + milliseconds(100);
        assert_eq!(image.advance_to(now), Some(1));
        assert_eq!(image.shown_reduction_denominator(), 4);
        assert_eq!(answer_request(&mut image, now), Some(1));
        assert_eq!(image.advance_to(now), Some(1));
        assert_eq!(image.shown_reduction_denominator(), 2);
    }

    #[test]
    fn asks_ever_later_after_losing_decoders_and_then_no_more() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 20], 0, start);
        let mut now = start;
        for seconds_to_wait in [0, 1, 2, 4] {
            now += Duration::from_seconds(100);
            let frame = image.next_frames_to_request(now).unwrap();
            image.did_request_frames(frame);
            image.lose_decoder(now);
            let earliest = now + Duration::from_seconds(seconds_to_wait);
            assert_eq!(
                image.next_frames_to_request(earliest - milliseconds(1)).is_none(),
                seconds_to_wait > 0
            );
            assert!(image.next_frames_to_request(earliest).is_some());
        }
        image.did_request_frames(0);
        image.lose_decoder(now);
        assert_eq!(image.next_frames_to_request(now + Duration::from_seconds(1000)), None);
    }

    #[test]
    fn drops_frames_of_the_wrong_size() {
        let start = MonotonicTime::now();
        let mut image = image_with_frames(&[100; 3], 0, start);
        image.did_request_frames(1);
        assert!(!image.receive_frames([1, 2], |_, _| false));
        assert!(!image.has_all_frames());
        // An answer that nothing asked for is dropped as well.
        assert!(!image.receive_frames([1, 2], |_, _| true));
    }
}
