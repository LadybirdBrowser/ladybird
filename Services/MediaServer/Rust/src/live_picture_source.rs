/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::raw_yuv_video_decoder::VideoFramePool;
use crate::video_encoder::VideoEncoder;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct Picture {
    pub storage: Arc<VideoFrameStorage>,
    pub format: RawYUVFormat,
    pub captured_at: MonotonicTime,
    pub sequence: u64,
}

pub(crate) type LatestPicture = Mutex<Option<Picture>>;

pub(crate) struct LivePictureSource {
    pool: Option<VideoFramePool>,
    latest: Arc<LatestPicture>,
    encoders: RefCell<Vec<Weak<VideoEncoder>>>,
    refresh_timer: Timer,
}

impl LivePictureSource {
    pub(crate) fn new(event_loop: EventLoopHandle) -> Rc<Self> {
        Rc::new_cyclic(|source| {
            let source = LoopBoundWeak::<Self>::new(event_loop.clone(), source.clone());
            let refresh_timer = Timer::create_repeating(event_loop, Duration::from_seconds(1), move || {
                if let Some(source) = source.upgrade() {
                    source.repeat_picture();
                }
            });
            Self {
                pool: VideoFramePool::create_with_limits(VideoFramePool::DEFAULT_BYTE_BUDGET, 32).ok(),
                latest: Arc::default(),
                encoders: RefCell::default(),
                refresh_timer,
            }
        })
    }

    pub(crate) fn latest(&self) -> &Arc<LatestPicture> {
        &self.latest
    }

    pub(crate) fn add_encoder(&self, encoder: &Rc<VideoEncoder>) {
        let mut encoders = self.encoders.borrow_mut();
        encoders.retain(|encoder| encoder.strong_count() > 0);
        encoders.push(Rc::downgrade(encoder));
        encoder.request_keyframe();
    }

    pub(crate) fn add_picture(&self, format: RawYUVFormat, captured_at: MonotonicTime, planes: &SharedMemoryMapping) {
        let Some(mut slot) = self.pool.as_ref().and_then(|pool| pool.try_acquire(planes.len())) else {
            return;
        };
        slot.copy_from_mapping(planes);
        let mut latest = self.latest.lock().unwrap();
        let sequence = latest.as_ref().map_or(1, |picture| picture.sequence.wrapping_add(1));
        *latest = Some(Picture {
            storage: slot.into_storage(),
            format,
            captured_at,
            sequence,
        });
        drop(latest);
        self.refresh_timer.restart();
        self.distribute();
    }

    fn repeat_picture(&self) {
        let mut latest = self.latest.lock().unwrap();
        let picture = latest.as_mut().unwrap();
        picture.captured_at = MonotonicTime::now();
        picture.sequence = picture.sequence.wrapping_add(1);
        drop(latest);
        self.distribute();
    }

    fn distribute(&self) {
        self.encoders.borrow_mut().retain(|encoder| {
            let Some(encoder) = encoder.upgrade() else {
                return false;
            };
            encoder.picture_available();
            true
        });
    }
}
