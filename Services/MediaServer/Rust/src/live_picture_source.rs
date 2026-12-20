/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::raw_yuv_video_decoder::VideoFramePool;
use crate::live_demuxer::LiveDemuxer;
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
    encoders_only: bool,
}

pub(crate) type LatestPicture = Mutex<Option<Picture>>;

struct Playback {
    demuxer: std::sync::Weak<LiveDemuxer>,
    source: LoopBoundWeak<LivePictureSource>,
}

impl Playback {
    fn give_latest_picture(&self) {
        if let Some(source) = self.source.upgrade()
            && let Some(picture) = source.playback_picture()
        {
            self.give_picture(&picture, MonotonicTime::now());
        }
    }

    fn give_picture(&self, picture: &Picture, captured_at: MonotonicTime) {
        if let Some(demuxer) = self.demuxer.upgrade() {
            demuxer.push_raw_video_picture(picture.format, captured_at, picture.storage.clone());
        }
    }
}

pub(crate) struct LivePictureSource {
    weak_self: LoopBoundWeak<Self>,
    pool: Option<VideoFramePool>,
    encoder_pool: Option<VideoFramePool>,
    latest: Arc<LatestPicture>,
    playbacks: RefCell<Vec<std::sync::Weak<Playback>>>,
    encoders: RefCell<Vec<Weak<VideoEncoder>>>,
    refresh_timer: Timer,
}

impl LivePictureSource {
    pub(crate) fn new(event_loop: EventLoopHandle) -> Rc<Self> {
        Rc::new_cyclic(|source| {
            let weak_self = LoopBoundWeak::<Self>::new(event_loop.clone(), source.clone());
            let source = weak_self.clone();
            let refresh_timer = Timer::create_repeating(event_loop, Duration::from_seconds(1), move || {
                if let Some(source) = source.upgrade() {
                    source.repeat_picture();
                }
            });
            Self {
                weak_self,
                pool: VideoFramePool::create_with_limits(VideoFramePool::DEFAULT_BYTE_BUDGET, 32).ok(),
                encoder_pool: VideoFramePool::create_with_limits(VideoFramePool::DEFAULT_BYTE_BUDGET, 2).ok(),
                latest: Arc::default(),
                playbacks: RefCell::default(),
                encoders: RefCell::default(),
                refresh_timer,
            }
        })
    }

    pub(crate) fn latest(&self) -> &Arc<LatestPicture> {
        &self.latest
    }

    pub(crate) fn add_playback(&self, demuxer: &Arc<LiveDemuxer>) {
        let playback = Arc::new(Playback {
            demuxer: Arc::downgrade(demuxer),
            source: self.weak_self.clone(),
        });
        playback.give_latest_picture();
        let weak_playback = Arc::downgrade(&playback);
        // Replacing the handler ends any previous subscription.
        demuxer.set_on_keyframe_needed(Some(Box::new(move || playback.give_latest_picture())));
        let mut playbacks = self.playbacks.borrow_mut();
        playbacks.retain(|playback| playback.strong_count() > 0);
        playbacks.push(weak_playback);
    }

    pub(crate) fn add_encoder(&self, encoder: &Rc<VideoEncoder>) {
        let mut encoders = self.encoders.borrow_mut();
        encoders.retain(|encoder| encoder.strong_count() > 0);
        encoders.push(Rc::downgrade(encoder));
        encoder.request_keyframe();
    }

    pub(crate) fn add_picture(&self, format: RawYUVFormat, captured_at: MonotonicTime, planes: &SharedMemoryMapping) {
        let slot = self.pool.as_ref().and_then(|pool| pool.try_acquire(planes.len()));
        let encoders_only = slot.is_none();
        let Some(mut slot) = slot.or_else(|| self.encoder_pool.as_ref()?.try_acquire(planes.len())) else {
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
            encoders_only,
        });
        drop(latest);
        self.refresh_timer.restart();
        self.distribute(!encoders_only);
    }

    // A picture taken while the pool was full can still be the last one of an idle canvas.
    fn playback_picture(&self) -> Option<Picture> {
        let mut picture = self.latest.lock().unwrap().clone()?;
        if picture.encoders_only {
            let buffer = picture.storage.pixel_buffer()?;
            let mut slot = self.pool.as_ref()?.try_acquire(buffer.size() as usize)?;
            slot.copy_from_mapping(&buffer.map_read_only().ok()?);
            picture.storage = slot.into_storage();
            picture.encoders_only = false;
            *self.latest.lock().unwrap() = Some(picture.clone());
        }
        Some(picture)
    }

    fn repeat_picture(&self) {
        let mut latest = self.latest.lock().unwrap();
        let picture = latest.as_mut().unwrap();
        picture.captured_at = MonotonicTime::now();
        picture.sequence = picture.sequence.wrapping_add(1);
        drop(latest);
        self.distribute(true);
    }

    fn distribute(&self, play: bool) {
        self.encoders.borrow_mut().retain(|encoder| {
            let Some(encoder) = encoder.upgrade() else {
                return false;
            };
            encoder.picture_available();
            true
        });
        if !play || self.playbacks.borrow().is_empty() {
            return;
        }
        let Some(picture) = self.playback_picture() else {
            return;
        };
        self.playbacks.borrow_mut().retain(|playback| {
            let Some(playback) = playback.upgrade() else {
                return false;
            };
            playback.give_picture(&picture, picture.captured_at);
            true
        });
    }
}
