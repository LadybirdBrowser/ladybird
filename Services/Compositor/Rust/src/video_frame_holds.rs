/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The video frames that a WebContent process holds, each named by its sink and the generation it was presented as.
//! The process counts its holds on the frame presented now in the page it shares with the sink. A frame that is
//! replaced while it is held is kept here until the last hold on it is released.

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::VideoSinkHandle;
use libcompositing_rust::video_frame_hold::{COPIED_FRAME_SINK, MAX_COPIED_FRAMES};
use libcompositing_rust::video_frame_presentation_page::{PresentedFrame, ReleaseResult, VideoFramePresentationPage};
use libmedia_rust::sinks::displaying_video_sink::DisplayingVideoSinkFrameCounts;
use libmedia_rust::video_frame::VideoFrame;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

struct Sink {
    page: VideoFramePresentationPage,
    generation: u64,
    frame: Option<Arc<VideoFrame>>,
    presented_frame: PresentedFrame,
}

struct RetainedFrame {
    frame: Option<Arc<VideoFrame>>,
    hold_count: u64,
}

type RetainedFrames = HashMap<(VideoSinkHandle, u64), RetainedFrame>;

#[derive(Default)]
pub struct VideoFrameHolds {
    sinks: HashMap<VideoSinkHandle, Sink>,
    copied_frames: HashMap<u64, Arc<VideoFrame>>,
    retained_frames: RetainedFrames,
}

impl VideoFrameHolds {
    /// A hold past this many retained frames keeps no frame.
    const MAX_RETAINED_FRAME_COUNT: usize = 64;

    pub fn register_copy(&mut self, frame: Arc<VideoFrame>) -> Option<u64> {
        if self.copied_frames.len() >= MAX_COPIED_FRAMES {
            return None;
        }
        let generation = frame.id();
        self.copied_frames.insert(generation, frame);
        Some(generation)
    }

    pub fn add_sink(&mut self, handle: VideoSinkHandle, page: VideoFramePresentationPage) {
        // WebContent may already hold generation 0 of the new page.
        self.remove_sink(handle);
        self.sinks.insert(
            handle,
            Sink {
                page,
                generation: 0,
                frame: None,
                presented_frame: PresentedFrame::default(),
            },
        );
    }

    /// The frames of the sink that are held outlive it.
    pub fn remove_sink(&mut self, handle: VideoSinkHandle) {
        if let Some(sink) = self.sinks.remove(&handle) {
            sink.retire_current_generation(
                handle,
                VideoFramePresentationPage::RETIRED_GENERATION,
                &mut self.retained_frames,
            );
        }
    }

    pub fn present_frame(
        &mut self,
        handle: VideoSinkHandle,
        frame: Option<Arc<VideoFrame>>,
        new_frame_counts: DisplayingVideoSinkFrameCounts,
        now: MonotonicTime,
    ) {
        let Some(sink) = self.sinks.get_mut(&handle) else {
            return;
        };
        if sink.frame.as_ref().map(Arc::as_ptr) == frame.as_ref().map(Arc::as_ptr) {
            self.add_frame_counts(handle, new_frame_counts);
            return;
        }
        let next_generation = sink.generation + 1;
        let media_time = frame.as_ref().map_or(Duration::zero(), |frame| frame.timestamp());
        sink.page.set_media_time_of_next_generation(next_generation, media_time);
        sink.retire_current_generation(handle, next_generation, &mut self.retained_frames);
        sink.generation = next_generation;
        sink.presented_frame = PresentedFrame {
            generation: next_generation,
            presented_frame_count: sink.presented_frame.presented_frame_count + new_frame_counts.presented,
            dropped_frame_count: sink.presented_frame.dropped_frame_count + new_frame_counts.dropped,
            media_time,
            presentation_time: now,
            width: frame.as_ref().map_or(0, |frame| frame.width()),
            height: frame.as_ref().map_or(0, |frame| frame.height()),
            frame_is_up_to_date: sink.presented_frame.frame_is_up_to_date,
        };
        sink.frame = frame;
        sink.page.publish_presented_frame(sink.presented_frame);
    }

    pub fn add_frame_counts(&mut self, handle: VideoSinkHandle, new_frame_counts: DisplayingVideoSinkFrameCounts) {
        if let Some(sink) = self.sinks.get_mut(&handle)
            && !new_frame_counts.is_zero()
        {
            sink.presented_frame.presented_frame_count += new_frame_counts.presented;
            sink.presented_frame.dropped_frame_count += new_frame_counts.dropped;
            sink.page.publish_presented_frame(sink.presented_frame);
        }
    }

    pub fn set_frame_is_up_to_date(&mut self, handle: VideoSinkHandle, frame_is_up_to_date: bool) {
        if let Some(sink) = self.sinks.get_mut(&handle)
            && sink.presented_frame.frame_is_up_to_date != frame_is_up_to_date
        {
            sink.presented_frame.frame_is_up_to_date = frame_is_up_to_date;
            sink.page.publish_presented_frame(sink.presented_frame);
        }
    }

    /// Answers whether there was such a hold.
    #[must_use]
    pub fn release_hold(&mut self, handle: VideoSinkHandle, generation: u64) -> bool {
        if handle == COPIED_FRAME_SINK {
            return self.copied_frames.remove(&generation).is_some();
        }
        if let Some(sink) = self.sinks.get(&handle)
            && sink.generation == generation
        {
            return sink.page.release_hold_if_current(generation) == ReleaseResult::Released;
        }
        let Entry::Occupied(mut retained_frame) = self.retained_frames.entry((handle, generation)) else {
            return false;
        };
        retained_frame.get_mut().hold_count -= 1;
        if retained_frame.get().hold_count == 0 {
            retained_frame.remove();
        }
        true
    }

    pub fn held_frame(&self, handle: VideoSinkHandle, generation: u64) -> Option<Arc<VideoFrame>> {
        if handle == COPIED_FRAME_SINK {
            return self.copied_frames.get(&generation).cloned();
        }
        if let Some(sink) = self.sinks.get(&handle)
            && sink.generation == generation
        {
            if !sink.page.is_held(generation) {
                return None;
            }
            return sink.frame.clone();
        }
        self.retained_frames.get(&(handle, generation))?.frame.clone()
    }
}

impl Sink {
    fn retire_current_generation(
        &self,
        handle: VideoSinkHandle,
        next_generation: u64,
        retained_frames: &mut RetainedFrames,
    ) {
        let replaced = self.page.replace_generation(next_generation);
        if replaced.generation != self.generation {
            ak::dbgln!(
                "Compositor: WebContent overwrote the generation of video sink {}",
                handle.0
            );
            return;
        }
        if replaced.hold_count == 0 {
            return;
        }
        let name = (handle, self.generation);
        retained_frames.remove(&name);
        let mut frame = self.frame.clone();
        let retained_frame_count = retained_frames.values().filter(|held| held.frame.is_some()).count();
        if frame.is_some() && retained_frame_count >= VideoFrameHolds::MAX_RETAINED_FRAME_COUNT {
            ak::dbgln!(
                "Compositor: Not keeping the frame of video sink {} held past its presentation, since {} already are",
                handle.0,
                retained_frame_count
            );
            frame = None;
        }
        retained_frames.insert(
            name,
            RetainedFrame {
                frame,
                hold_count: replaced.hold_count,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libmedia_rust::test_support::create_test_frame;

    fn page_of_web_content_and_compositor() -> (VideoFramePresentationPage, VideoFramePresentationPage) {
        let web_content = VideoFramePresentationPage::allocate().unwrap();
        let compositor = web_content.share().unwrap();
        (web_content, compositor)
    }

    #[test]
    fn copied_frames_have_their_own_limit_and_owner() {
        let mut holds = VideoFrameHolds::default();
        let mut other = VideoFrameHolds::default();
        let frame = || create_test_frame(Duration::zero(), Duration::from_milliseconds(40));
        let first = holds.register_copy(frame()).unwrap();
        for _ in 1..MAX_COPIED_FRAMES {
            assert!(holds.register_copy(frame()).is_some());
        }
        assert!(holds.register_copy(frame()).is_none());
        assert!(other.held_frame(COPIED_FRAME_SINK, first).is_none());
        assert!(!other.release_hold(COPIED_FRAME_SINK, first));
        assert!(holds.held_frame(COPIED_FRAME_SINK, first).is_some());
        assert!(holds.release_hold(COPIED_FRAME_SINK, first));
        assert!(holds.held_frame(COPIED_FRAME_SINK, first).is_none());
        assert!(holds.register_copy(frame()).is_some());
        assert!(holds.retained_frames.is_empty());
    }

    #[test]
    fn only_a_held_generation_can_be_read() {
        let handle = VideoSinkHandle(1);
        let (client, page) = page_of_web_content_and_compositor();
        let mut holds = VideoFrameHolds::default();
        holds.add_sink(handle, page);
        holds.present_frame(
            handle,
            Some(create_test_frame(Duration::zero(), Duration::from_milliseconds(40))),
            DisplayingVideoSinkFrameCounts::default(),
            MonotonicTime::from_nanoseconds(1),
        );
        let generation = client.current_generation();
        assert!(holds.held_frame(handle, generation).is_none());
        assert!(client.hold_generation(generation));
        assert!(holds.held_frame(handle, generation).is_some());
        assert!(holds.held_frame(VideoSinkHandle(2), generation).is_none());
        assert!(holds.held_frame(handle, generation + 1).is_none());
        assert!(holds.release_hold(handle, generation));
        assert!(holds.held_frame(handle, generation).is_none());
    }

    // Every frame kept for a hold keeps its buffer open in the Compositor, so a WebContent holding one frame after
    // another must not make it keep them all.
    #[test]
    fn holds_keep_only_so_many_frames_past_their_presentation() {
        const MAX: usize = VideoFrameHolds::MAX_RETAINED_FRAME_COUNT;
        let handle = VideoSinkHandle(1);
        let (page_of_web_content, page) = page_of_web_content_and_compositor();
        let mut holds = VideoFrameHolds::default();
        holds.add_sink(handle, page);

        let frames = [(); 2].map(|()| create_test_frame(Duration::zero(), Duration::from_milliseconds(40)));
        let present = |holds: &mut VideoFrameHolds, frame: &Arc<VideoFrame>| {
            holds.present_frame(
                handle,
                Some(frame.clone()),
                DisplayingVideoSinkFrameCounts::default(),
                MonotonicTime::from_nanoseconds(1),
            );
        };

        // Each frame is held while it is presented, then kept for its hold once the next one replaces it.
        let mut held_generations = Vec::new();
        for index in 0..=MAX {
            present(&mut holds, &frames[index % 2]);
            held_generations.push(page_of_web_content.hold_current_generation().unwrap());
        }
        present(&mut holds, &frames[(MAX + 1) % 2]);

        assert!(holds.held_frame(handle, held_generations[0]).is_some());
        assert!(holds.held_frame(handle, held_generations[MAX - 1]).is_some());
        assert!(holds.held_frame(handle, held_generations[MAX]).is_none());

        // The hold that kept no frame is still released as any other, and a released frame makes room for another.
        assert!(holds.release_hold(handle, held_generations[MAX]));
        assert!(!holds.release_hold(handle, held_generations[MAX]));
        assert!(holds.release_hold(handle, held_generations[0]));
        present(&mut holds, &frames[0]);
        let generation = page_of_web_content.hold_current_generation().unwrap();
        present(&mut holds, &frames[1]);
        assert!(holds.held_frame(handle, generation).is_some());
    }

    #[test]
    fn a_held_frame_outlives_its_sink() {
        let handle = VideoSinkHandle(1);
        let (page_of_web_content, page) = page_of_web_content_and_compositor();
        let mut holds = VideoFrameHolds::default();
        holds.add_sink(handle, page);
        let media_time = Duration::from_milliseconds(80);
        let frame = create_test_frame(media_time, Duration::from_milliseconds(40));
        holds.present_frame(
            handle,
            Some(frame.clone()),
            DisplayingVideoSinkFrameCounts::default(),
            MonotonicTime::from_nanoseconds(1),
        );
        let generation = page_of_web_content.hold_current_generation().unwrap();
        assert_eq!(page_of_web_content.media_time_if_current(generation), Some(media_time));

        holds.remove_sink(handle);
        let held_frame = holds.held_frame(handle, generation).unwrap();
        assert!(Arc::ptr_eq(&held_frame, &frame));
        assert!(holds.release_hold(handle, generation));
        assert!(holds.held_frame(handle, generation).is_none());
    }
}
