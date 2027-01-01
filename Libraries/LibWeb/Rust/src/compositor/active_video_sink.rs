/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The video sink that a media element shows, and the frames of it that WebContent holds.

use super::connection::CompositorConnection;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::VideoSinkHandle;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    AddVideoSink, BringVideoSinkUpToDate, ReleaseVideoFrameHold, RemoveVideoSink,
};
use libcompositing_rust::video_frame_hold::{ReleaseThroughCompositor, VideoFrameHold};
use libcompositing_rust::video_frame_presentation_page::{PresentedFrame, VideoFramePresentationPage};
use libmedia_rust::limits::MAX_VIDEO_FRAME_DIMENSION;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, Default)]
pub struct VideoFrameCounts {
    pub presented: u64,
    pub dropped: u64,
}

impl VideoFrameCounts {
    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            presented: self.presented.wrapping_add(other.presented),
            dropped: self.dropped.wrapping_add(other.dropped),
        }
    }

    pub(crate) fn minus(self, other: Self) -> Self {
        Self {
            presented: self.presented.wrapping_sub(other.presented),
            dropped: self.dropped.wrapping_sub(other.dropped),
        }
    }
}

struct Registration {
    connection: Rc<CompositorConnection>,
    page: Rc<VideoFramePresentationPage>,
    release_through_compositor: ReleaseThroughCompositor,
    latest_hold: Weak<VideoFrameHold>,
    /// The held frame, and its time in the media.
    hold_for_video_frame_callbacks: Option<(Rc<VideoFrameHold>, Duration)>,
}

impl Registration {
    fn presented_frame(&self) -> Option<PresentedFrame> {
        self.page.presented_frame(MAX_VIDEO_FRAME_DIMENSION)
    }
}

pub struct ActiveVideoSink {
    handle: VideoSinkHandle,
    registration: RefCell<Option<Registration>>,
    frame_counts_of_earlier_pages: Cell<VideoFrameCounts>,
    frame_counts_of_this_page: Cell<VideoFrameCounts>,
}

impl ActiveVideoSink {
    pub(crate) fn new(handle: VideoSinkHandle) -> Self {
        Self {
            handle,
            registration: RefCell::new(None),
            frame_counts_of_earlier_pages: Cell::default(),
            frame_counts_of_this_page: Cell::default(),
        }
    }

    pub(crate) fn handle(&self) -> VideoSinkHandle {
        self.handle
    }

    pub(crate) fn register_with(&self, connection: Rc<CompositorConnection>) {
        let is_registered = |registration: &Registration| Rc::ptr_eq(&registration.connection, &connection);
        if self.registration.borrow().as_ref().is_some_and(is_registered) {
            connection.ensure_video_presentation_channel();
            return;
        }
        self.unregister();
        let pages = VideoFramePresentationPage::allocate().and_then(|page| Ok((page.share()?, page)));
        let (presentation_page, page) = match pages {
            Ok(pages) => pages,
            Err(error) => {
                ak::dbgln!("Could not share the presentation page of a video sink with the compositor: {error}");
                return;
            }
        };
        connection.add_video_sink(AddVideoSink {
            video_sink_handle: self.handle,
            presentation_page,
        });
        self.frame_counts_of_earlier_pages.set(
            self.frame_counts_of_earlier_pages
                .get()
                .plus(self.frame_counts_of_this_page.take()),
        );
        let release_through_compositor: ReleaseThroughCompositor = {
            let connection = connection.clone();
            Rc::new(move |video_sink_handle, generation| {
                connection.post(ReleaseVideoFrameHold {
                    video_sink_handle,
                    generation,
                });
            })
        };
        *self.registration.borrow_mut() = Some(Registration {
            connection,
            page: Rc::new(page),
            release_through_compositor,
            latest_hold: Weak::new(),
            hold_for_video_frame_callbacks: None,
        });
    }

    pub(crate) fn unregister(&self) {
        if let Some(registration) = self.registration.take() {
            registration.connection.post(RemoveVideoSink {
                video_sink_handle: self.handle,
            });
        }
    }

    pub(crate) fn frame_is_up_to_date(&self) -> bool {
        self.registration.borrow().as_ref().is_none_or(|registration| {
            registration
                .presented_frame()
                .is_some_and(|presented_frame| presented_frame.frame_is_up_to_date)
        })
    }

    /// Waits for the compositor to say that the sink's frame follows its clock, until the deadline if there is one.
    pub(crate) fn bring_frame_up_to_date(&self, deadline: Option<MonotonicTime>) {
        // NB: A compositor that is lost while this waits has the page unregister the sink.
        let connection = self
            .registration
            .borrow()
            .as_ref()
            .map(|registration| registration.connection.clone());
        let Some(connection) = connection else {
            return;
        };
        let request = BringVideoSinkUpToDate {
            video_sink_handle: self.handle,
        };
        match deadline {
            Some(deadline) => connection.request_until(request, deadline),
            None => _ = connection.request(request),
        }
    }

    pub fn capture_current_frame(&self) -> Option<Rc<VideoFrameHold>> {
        let mut registration = self.registration.borrow_mut();
        let registration = registration.as_mut()?;
        if let Some((hold, _)) = &registration.hold_for_video_frame_callbacks {
            return Some(hold.clone());
        }
        let latest_hold = registration.latest_hold.upgrade();
        if let Some(hold) = latest_hold
            && hold.generation() == registration.page.current_generation()
        {
            return Some(hold);
        }
        let hold = VideoFrameHold::hold_current_frame(
            &registration.page,
            self.handle,
            &registration.release_through_compositor,
        )?;
        registration.latest_hold = Rc::downgrade(&hold);
        Some(hold)
    }

    /// The frame that capture_current_frame() captures, and its time in the media.
    pub fn capture_current_frame_and_media_time(&self) -> Option<(Rc<VideoFrameHold>, Duration)> {
        const MAX_ATTEMPTS_WHILE_FRAMES_ARE_PRESENTED: usize = 8;
        if let Some(registration) = self.registration.borrow().as_ref()
            && let Some(held) = &registration.hold_for_video_frame_callbacks
        {
            return Some(held.clone());
        }
        (0..MAX_ATTEMPTS_WHILE_FRAMES_ARE_PRESENTED).find_map(|_| {
            let hold = self.capture_current_frame()?;
            let media_time = hold.media_time_if_current()?;
            Some((hold, media_time))
        })
    }

    /// Answers the frame with the count of all frames that the sink has presented.
    pub(crate) fn hold_presented_frame_for_video_frame_callbacks(&self) -> Option<PresentedFrame> {
        const MAX_ATTEMPTS_WHILE_FRAMES_ARE_PRESENTED: usize = 8;
        let mut registration = self.registration.borrow_mut();
        let registration = registration.as_mut()?;
        for _ in 0..MAX_ATTEMPTS_WHILE_FRAMES_ARE_PRESENTED {
            let presented_frame = registration.presented_frame()?;
            self.note_frame_counts(&presented_frame);
            if presented_frame.presented_frame_count == 0 {
                return None;
            }
            let Some(hold) = VideoFrameHold::hold_frame_of_generation(
                &registration.page,
                self.handle,
                presented_frame.generation,
                &registration.release_through_compositor,
            ) else {
                continue;
            };
            registration.hold_for_video_frame_callbacks = Some((hold, presented_frame.media_time));
            return Some(PresentedFrame {
                presented_frame_count: self.noted_frame_counts().presented,
                ..presented_frame
            });
        }
        None
    }

    pub(crate) fn release_frame_held_for_video_frame_callbacks(&self) {
        if let Some(registration) = self.registration.borrow_mut().as_mut() {
            registration.hold_for_video_frame_callbacks = None;
        }
    }

    pub(crate) fn frame_counts(&self) -> VideoFrameCounts {
        if let Some(registration) = self.registration.borrow().as_ref()
            && let Some(presented_frame) = registration.presented_frame()
        {
            self.note_frame_counts(&presented_frame);
        }
        self.noted_frame_counts()
    }

    fn note_frame_counts(&self, presented_frame: &PresentedFrame) {
        self.frame_counts_of_this_page.set(VideoFrameCounts {
            presented: presented_frame.presented_frame_count,
            dropped: presented_frame.dropped_frame_count,
        });
    }

    fn noted_frame_counts(&self) -> VideoFrameCounts {
        self.frame_counts_of_earlier_pages
            .get()
            .plus(self.frame_counts_of_this_page.get())
    }
}

impl Drop for ActiveVideoSink {
    fn drop(&mut self) {
        self.unregister();
    }
}
