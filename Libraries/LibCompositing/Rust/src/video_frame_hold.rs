/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::commands::VideoSinkHandle;
use crate::video_frame_presentation_page::{ReleaseResult, VideoFramePresentationPage};
use ak::time::Duration;
use std::cell::Cell;
use std::rc::Rc;

pub type ReleaseThroughCompositor = Rc<dyn Fn(VideoSinkHandle, u64)>;

pub const COPIED_FRAME_SINK: VideoSinkHandle = VideoSinkHandle(0);
pub const MAX_COPIED_FRAMES: usize = 32;

pub struct VideoFrameHold {
    page: Option<Rc<VideoFramePresentationPage>>,
    sink_handle: VideoSinkHandle,
    generation: u64,
    release_through_compositor: ReleaseThroughCompositor,
    was_sent_to_compositor: Cell<bool>,
}

impl VideoFrameHold {
    pub fn copied(generation: u64, release_through_compositor: ReleaseThroughCompositor) -> Rc<Self> {
        Rc::new(Self {
            page: None,
            sink_handle: COPIED_FRAME_SINK,
            generation,
            release_through_compositor,
            was_sent_to_compositor: Cell::new(true),
        })
    }

    pub fn hold_current_frame(
        page: &Rc<VideoFramePresentationPage>,
        sink_handle: VideoSinkHandle,
        release_through_compositor: &ReleaseThroughCompositor,
    ) -> Option<Rc<Self>> {
        let generation = page.hold_current_generation()?;
        Some(Self::of_held_generation(
            page,
            sink_handle,
            generation,
            release_through_compositor,
        ))
    }

    pub fn hold_frame_of_generation(
        page: &Rc<VideoFramePresentationPage>,
        sink_handle: VideoSinkHandle,
        generation: u64,
        release_through_compositor: &ReleaseThroughCompositor,
    ) -> Option<Rc<Self>> {
        page.hold_generation(generation)
            .then(|| Self::of_held_generation(page, sink_handle, generation, release_through_compositor))
    }

    fn of_held_generation(
        page: &Rc<VideoFramePresentationPage>,
        sink_handle: VideoSinkHandle,
        generation: u64,
        release_through_compositor: &ReleaseThroughCompositor,
    ) -> Rc<Self> {
        Rc::new(Self {
            page: Some(page.clone()),
            sink_handle,
            generation,
            release_through_compositor: release_through_compositor.clone(),
            was_sent_to_compositor: Cell::new(false),
        })
    }

    pub fn sink_handle(&self) -> VideoSinkHandle {
        self.sink_handle
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn media_time_if_current(&self) -> Option<Duration> {
        self.page.as_ref()?.media_time_if_current(self.generation)
    }

    pub fn note_sent_to_compositor(&self) {
        self.was_sent_to_compositor.set(true);
    }
}

impl Drop for VideoFrameHold {
    fn drop(&mut self) {
        if !self.was_sent_to_compositor.get()
            && let Some(page) = &self.page
            && page.release_hold_if_current(self.generation) == ReleaseResult::Released
        {
            return;
        }
        (self.release_through_compositor)(self.sink_handle, self.generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_frame_presentation_page::tests::page_of_web_content_and_compositor;
    use std::cell::RefCell;

    struct HeldFrame {
        hold: Rc<VideoFrameHold>,
        page_of_compositor: VideoFramePresentationPage,
        released_through_compositor: Rc<RefCell<Vec<(VideoSinkHandle, u64)>>>,
    }

    fn hold_frame_of_generation_1() -> HeldFrame {
        let (page, page_of_compositor) = page_of_web_content_and_compositor();
        page_of_compositor.replace_generation(1);
        let released_through_compositor = Rc::new(RefCell::new(Vec::new()));
        let release: ReleaseThroughCompositor = {
            let released = released_through_compositor.clone();
            Rc::new(move |sink_handle, generation| released.borrow_mut().push((sink_handle, generation)))
        };
        let hold = VideoFrameHold::hold_current_frame(&Rc::new(page), VideoSinkHandle(7), &release).unwrap();
        assert_eq!(hold.generation(), 1);
        HeldFrame {
            hold,
            page_of_compositor,
            released_through_compositor,
        }
    }

    #[test]
    fn an_unsent_hold_is_released_in_place() {
        let held = hold_frame_of_generation_1();
        drop(held.hold);
        assert!(held.released_through_compositor.borrow().is_empty());
        assert_eq!(held.page_of_compositor.replace_generation(2).hold_count, 0);
    }

    #[test]
    fn a_sent_hold_is_released_through_the_compositor() {
        let held = hold_frame_of_generation_1();
        held.hold.note_sent_to_compositor();
        drop(held.hold);
        assert_eq!(*held.released_through_compositor.borrow(), [(VideoSinkHandle(7), 1)]);
        assert_eq!(held.page_of_compositor.replace_generation(2).hold_count, 1);
    }

    #[test]
    fn an_unsent_hold_on_a_replaced_generation_is_released_through_the_compositor() {
        let held = hold_frame_of_generation_1();
        assert_eq!(held.page_of_compositor.replace_generation(2).hold_count, 1);
        drop(held.hold);
        assert_eq!(*held.released_through_compositor.borrow(), [(VideoSinkHandle(7), 1)]);
    }
}
