/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::raw_yuv_video_decoder::{AcquiredSlot, VideoFramePool};
use crate::live_demuxer::LiveDemuxer;
use crate::picture_feed::PictureFeed;
use crate::video_encoder::VideoEncoder;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libipc_rust::ChannelEnd;
use libipc_rust::wire::Misbehavior;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::ipc_types::picture_feed_client;
use libmedia_rust::video_frame_metadata::{FramePlaneLayout, VideoFrameMetadata, frame_plane_layout};
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
pub(crate) enum PicturePacking {
    Adjacent,
    Bgra { pitch: usize },
}

pub(crate) struct MappedPicture {
    packing: PicturePacking,
    format: RawYUVFormat,
    layout: FramePlaneLayout,
    planes: SharedMemoryMapping,
}

impl MappedPicture {
    pub(crate) fn new(
        metadata: &VideoFrameMetadata,
        pixels: AnonymousBuffer,
        packing: PicturePacking,
    ) -> Result<Self, Misbehavior> {
        if metadata.alpha_type.is_some() {
            return Err(Misbehavior("Live video picture with alpha"));
        }
        let Ok(layout) = frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, false) else {
            return Err(Misbehavior("Live video picture without a plane layout"));
        };
        let Some((buffer_size, shared_memory)) = pixels.shared_memory else {
            return Err(Misbehavior("Live video picture without a buffer"));
        };
        let byte_count = match packing {
            PicturePacking::Adjacent => [layout.y_size, layout.u_size, layout.v_size].into_iter().sum(),
            PicturePacking::Bgra { pitch } => {
                if pitch < (metadata.size.width() as usize).saturating_mul(4) {
                    return Err(Misbehavior("Invalid picture pitch"));
                }
                pitch
                    .checked_mul(metadata.size.height() as usize)
                    .ok_or(Misbehavior("Picture too large"))?
            }
        } as u64;
        if buffer_size < byte_count {
            return Err(Misbehavior("Live video picture larger than its buffer"));
        }

        // Map only the picture, even in a larger buffer. Mapping checks the size and seals the buffer against shrinking.
        let planes = AnonymousBuffer {
            shared_memory: Some((byte_count, shared_memory)),
        }
        .map_read_only()
        .map_err(|_| Misbehavior("Invalid live video picture buffer"))?;
        Ok(Self {
            packing,
            format: RawYUVFormat {
                size: metadata.size,
                bit_depth: metadata.bit_depth,
                subsampling: metadata.subsampling,
                cicp: metadata.color_metadata.cicp,
            },
            layout,
            planes,
        })
    }
}

/// Fills the slot with planes of green, blue and red, which is the order that the identity matrix has them in. The alpha
/// is taken to have been multiplied into the colors already, which leaves the picture as it looks on black.
fn write_bgra_as_rgb_planes(
    pixels: &SharedMemoryMapping,
    pitch: usize,
    size: IntSize,
    layout: &FramePlaneLayout,
    slot: &mut AcquiredSlot,
) {
    const BYTES_PER_PIXEL: usize = 4;
    const BLUE: usize = 0;
    const GREEN: usize = 1;
    const RED: usize = 2;
    let (width, height) = (size.width() as usize, size.height() as usize);
    assert!(pitch >= width.saturating_mul(BYTES_PER_PIXEL) && pixels.len() >= pitch.saturating_mul(height));
    assert!(slot.size() >= layout.total_byte_count && layout.v_size == width.saturating_mul(height));

    for row in 0..height {
        for (plane_offset, color) in [(0, GREEN), (layout.u_offset, BLUE), (layout.v_offset, RED)] {
            // SAFETY: The mapping holds the rows of pixels, and the separate slot the planes, as was just checked. The
            //         writer of the pixels may change them meanwhile, so they are only read through pointers.
            unsafe {
                let colors_of_row = pixels.as_ptr().add(row.wrapping_mul(pitch)).add(color);
                let samples_of_row = slot.as_mut_ptr().add(plane_offset).add(row.wrapping_mul(width));
                for column in 0..width {
                    *samples_of_row.add(column) = *colors_of_row.add(column.wrapping_mul(BYTES_PER_PIXEL));
                }
            }
        }
    }
}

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
    picture_feed: RefCell<Option<Rc<PictureFeed>>>,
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
                picture_feed: RefCell::default(),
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

    pub(crate) fn set_feed(
        self: &Rc<Self>,
        event_loop: EventLoopHandle,
        pictures: ChannelEnd<{ picture_feed_client::ENDPOINT_MAGIC }>,
    ) {
        self.picture_feed
            .replace(PictureFeed::connect(event_loop, pictures, Rc::downgrade(self)));
    }

    pub(crate) fn add_picture(&self, captured_at: MonotonicTime, picture: &MappedPicture) {
        let MappedPicture {
            format,
            layout,
            planes,
            packing,
        } = picture;
        let size = layout.total_byte_count;
        let Some((mut slot, encoders_only)) = self.try_acquire_slot(size) else {
            return;
        };
        if let PicturePacking::Bgra { pitch } = *packing {
            write_bgra_as_rgb_planes(planes, pitch, format.size, layout, &mut slot);
        } else if planes.len() == size {
            slot.copy_from_mapping(planes);
        } else {
            // The camera packs the planes together. The pool aligns their starts.
            let mut source = planes.as_ptr();
            for (offset, length) in [
                (0, layout.y_size),
                (layout.u_offset, layout.u_size),
                (layout.v_offset, layout.v_size),
            ] {
                // SAFETY: The mapping holds the three planes in order. The separate slot holds the full layout.
                unsafe {
                    std::ptr::copy_nonoverlapping(source, slot.as_mut_ptr().add(offset), length);
                    source = source.add(length);
                }
            }
        }
        self.replace_latest_picture(slot, *format, captured_at, encoders_only);
    }

    pub(crate) fn add_black_picture(&self, size: IntSize) {
        let format = RawYUVFormat::of_black_picture(size);
        let Ok(layout) = frame_plane_layout(format.size, format.bit_depth, format.subsampling, false) else {
            return;
        };
        let Some((mut slot, encoders_only)) = self.try_acquire_slot(layout.total_byte_count) else {
            return;
        };
        // SAFETY: The slot's bytes are mapped for writing for as long as the slot is held.
        unsafe { format.fill_with_black(slot.as_mut_ptr(), slot.size()) };
        self.replace_latest_picture(slot, format, MonotonicTime::now(), encoders_only);
    }

    // Returns whether only encoders may use the slot, which is so once playbacks hold the rest.
    fn try_acquire_slot(&self, byte_count: usize) -> Option<(AcquiredSlot, bool)> {
        if let Some(slot) = self.pool.as_ref().and_then(|pool| pool.try_acquire(byte_count)) {
            return Some((slot, false));
        }
        Some((self.encoder_pool.as_ref()?.try_acquire(byte_count)?, true))
    }

    fn replace_latest_picture(
        &self,
        slot: AcquiredSlot,
        format: RawYUVFormat,
        captured_at: MonotonicTime,
        encoders_only: bool,
    ) {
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
