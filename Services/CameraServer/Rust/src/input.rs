/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::conversion::{FrameConverter, RawFrame};
use crate::owner_loop_weak::OwnerLoopWeak;
use crate::session::{CaptureSession, StreamRequest};
use ak::time::{Duration, MonotonicTime};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameBufferSet, FrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

// As Camera::CaptureFailure of Libraries/LibCamera/CaptureFailure.h.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureFailure {
    Refused = 0,
    DeviceUnavailable = 1,
}

// The buffers of each stream, all of which its reader may hold at once.
pub const BUFFER_COUNT: usize = 3;

#[derive(Clone, Copy)]
struct Format {
    camera_size: Size<u32>,
    picture_size: Size<u32>,
}

#[derive(Clone, Copy, Default)]
enum InputState {
    #[default]
    AwaitingFormat,
    Open(Format),
    Ended,
}

#[derive(Default)]
struct Decisions {
    state: InputState,
    // Tells the frames made for the reader that is attached from those made for one before it.
    reader_generation: Option<u64>,
    // Where the camera is faster than the request, how far apart the frames kept are, and when the next is due.
    frame_interval: Option<Duration>,
    next_frame_time: Option<MonotonicTime>,
}

impl Decisions {
    // A quarter of an interval early is close enough, as frames never come exactly on time, and a camera that stalled is
    // not owed the frames it missed.
    fn keeps_frame_captured_at(&mut self, captured_at: MonotonicTime) -> bool {
        let Some(interval) = self.frame_interval else {
            return true;
        };
        let tolerance = interval.scaled_by(1, 4);
        if self
            .next_frame_time
            .is_some_and(|next_frame_time| captured_at + tolerance < next_frame_time)
        {
            return false;
        }
        let next_frame_time = self.next_frame_time.unwrap_or(captured_at) + interval;
        self.next_frame_time = Some(next_frame_time.max(captured_at));
        true
    }
}

// What a camera's backend tells a stream: the format it decided on, its frames and its end. Any thread may call it, and
// the backend may hold it after the session is gone.
pub struct FrameInput {
    request: StreamRequest,
    storage: FrameStorage,
    session: OwnerLoopWeak<CaptureSession>,
    decisions: Mutex<Decisions>,
    // Apart from the decisions, so that the owner never waits for a conversion.
    converter: Mutex<Option<FrameConverter>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FrameInput {
    pub(crate) fn new(request: StreamRequest, session: OwnerLoopWeak<CaptureSession>) -> Self {
        Self {
            request,
            storage: FrameStorage::new(PictureFormat::CAMERA_I420, BUFFER_COUNT),
            session,
            decisions: Mutex::default(),
            converter: Mutex::default(),
        }
    }

    // The session is ready with the first usable size, and ends at a size that differs from it.
    pub fn format_decided(&self, width: u32, height: u32, frame_rate: u32) {
        let camera_size = Size::new(width, height);
        let mut decisions = lock(&self.decisions);
        match decisions.state {
            InputState::Ended => return,
            InputState::Open(format) if camera_size == format.camera_size => {
                // The stream keeps the rate it was told of first, which is the most it is sent at.
                decisions.frame_interval = self.frame_interval_for(frame_rate);
                return;
            }
            InputState::Open(_) => {
                decisions.state = InputState::Ended;
                drop(decisions);
                ak::warnln!("CameraServer: The camera changed the size of its pictures");
                self.post_end(CaptureFailure::DeviceUnavailable);
                return;
            }
            InputState::AwaitingFormat => {}
        }

        let Some((converter, buffer_set)) = self.prepare_pictures_of(camera_size) else {
            decisions.state = InputState::Ended;
            drop(decisions);
            ak::warnln!("CameraServer: Could not make pictures of a {width}x{height} camera");
            self.post_end(CaptureFailure::DeviceUnavailable);
            return;
        };
        let picture_size = converter.picture_size();
        *lock(&self.converter) = Some(converter);
        decisions.state = InputState::Open(Format {
            camera_size,
            picture_size,
        });
        decisions.frame_interval = self.frame_interval_for(frame_rate);
        let frame_rate = if decisions.frame_interval.is_some() {
            self.request.frame_rate
        } else {
            frame_rate
        };
        drop(decisions);
        self.session
            .post(move |session| session.input_is_ready(picture_size, frame_rate, buffer_set));
    }

    // The buffers are made at once, so that a stream that cannot have them ends before it is ready.
    fn prepare_pictures_of(&self, camera_size: Size<u32>) -> Option<(FrameConverter, Arc<FrameBufferSet>)> {
        let converter = FrameConverter::new(camera_size, self.request.size())?;
        let buffer_set = self.storage.buffer_set_for(converter.picture_size())?;
        Some((converter, buffer_set))
    }

    fn frame_interval_for(&self, camera_frame_rate: u32) -> Option<Duration> {
        let requested_frame_rate = self.request.frame_rate;
        if requested_frame_rate == 0 || requested_frame_rate >= camera_frame_rate {
            return None;
        }
        Some(Duration::from_time_units(1, 1, requested_frame_rate))
    }

    // A frame that cannot reach a reader is not converted, and one that fails to convert gives its buffer back.
    pub fn frame_arrived(&self, frame: &RawFrame<'_>, captured_at: MonotonicTime) {
        let Some((mut buffer, reader_generation)) = self.reserve_buffer_for(frame, captured_at) else {
            return;
        };
        let converted = match (lock(&self.converter).as_mut(), buffer.planes()) {
            (Some(converter), Some(mut picture)) => converter.convert(frame, &mut picture).is_ok(),
            _ => false,
        };
        if !converted {
            return;
        }
        self.session
            .post(move |session| session.frame_converted(reader_generation, buffer, captured_at));
    }

    fn reserve_buffer_for(&self, frame: &RawFrame<'_>, captured_at: MonotonicTime) -> Option<(FrameBuffer, u64)> {
        let mut decisions = lock(&self.decisions);
        let InputState::Open(format) = decisions.state else {
            return None;
        };
        let reader_generation = decisions.reader_generation?;
        if Size::new(frame.width, frame.height) != format.camera_size {
            return None;
        }
        if !decisions.keeps_frame_captured_at(captured_at) {
            return None;
        }
        let buffer = self.storage.take(format.picture_size)?;
        Some((buffer, reader_generation))
    }

    pub fn ended(&self, failure: CaptureFailure) {
        let mut decisions = lock(&self.decisions);
        if matches!(decisions.state, InputState::Ended) {
            return;
        }
        decisions.state = InputState::Ended;
        drop(decisions);
        self.post_end(failure);
    }

    fn post_end(&self, failure: CaptureFailure) {
        self.session.post(move |session| session.input_ended(failure));
    }

    // A new reader is owed the next frame.
    pub(crate) fn reader_changed(&self, reader_generation: Option<u64>) {
        let mut decisions = lock(&self.decisions);
        decisions.reader_generation = reader_generation;
        decisions.next_frame_time = None;
    }

    pub(crate) fn close(&self) {
        lock(&self.decisions).state = InputState::Ended;
    }

    #[cfg(test)]
    pub(crate) fn frames_out(&self) -> usize {
        self.storage.frames_out()
    }
}
