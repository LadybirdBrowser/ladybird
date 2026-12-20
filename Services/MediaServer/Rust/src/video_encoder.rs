/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::ClientConnection;
use crate::decoders::raw_yuv::RawYUVFormat;
use crate::ipc_types::media_client::messages;
use ak::time::MonotonicTime;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::codec_id::CodecID;
use std::sync::{Arc, Condvar, Mutex};

struct Picture {
    id: u64,
    captured_at: MonotonicTime,
    as_keyframe: bool,
    format: RawYUVFormat,
    planes: SharedMemoryMapping,
}

#[derive(Default)]
struct State {
    pending: Option<Picture>,
    stopped: bool,
}

struct Queue {
    state: Mutex<State>,
    wake: Condvar,
    connection: Arc<ClientConnection>,
    event_loop: EventLoopHandle,
}

pub(crate) struct VideoEncoder {
    queue: Arc<Queue>,
}

impl VideoEncoder {
    pub(crate) fn new(
        id: u64,
        codec_id: CodecID,
        connection: Arc<ClientConnection>,
        event_loop: EventLoopHandle,
    ) -> Self {
        let queue = Arc::new(Queue {
            state: Mutex::default(),
            wake: Condvar::new(),
            connection,
            event_loop,
        });
        let worker = queue.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("VideoEncoder".into())
            .spawn(move || worker.run(id, codec_id))
        {
            ak::dbgln!("VideoEncoder: Unable to start encoder thread: {error}");
            queue.state.lock().unwrap().stopped = true;
        }
        Self { queue }
    }

    pub(crate) fn encode(
        &self,
        id: u64,
        captured_at: MonotonicTime,
        as_keyframe: bool,
        format: RawYUVFormat,
        planes: SharedMemoryMapping,
    ) {
        let mut state = self.queue.state.lock().unwrap();
        let picture = Picture {
            id,
            captured_at,
            as_keyframe: as_keyframe || state.pending.as_ref().is_some_and(|picture| picture.as_keyframe),
            format,
            planes,
        };
        let discarded = if state.stopped {
            Some(picture)
        } else {
            self.queue.wake.notify_one();
            state.pending.replace(picture)
        };
        drop(state);
        if let Some(discarded) = discarded {
            self.queue.picture_taken(discarded);
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        let mut state = self.queue.state.lock().unwrap();
        state.stopped = true;
        let pending = state.pending.take();
        drop(state);
        self.queue.wake.notify_one();
        if let Some(pending) = pending {
            self.queue.picture_taken(pending);
        }
    }
}

impl Queue {
    fn next_picture(&self) -> Option<Picture> {
        let mut state = self.state.lock().unwrap();
        while state.pending.is_none() && !state.stopped {
            state = self.wake.wait(state).unwrap();
        }
        state.pending.take()
    }

    fn picture_taken(&self, picture: Picture) {
        let picture_id = picture.id;
        // The renderer may reuse the buffer as soon as it gets the answer.
        drop(picture);
        let connection = self.connection.clone();
        let answer = move || {
            let _ = connection.post(messages::LiveVideoPictureTaken { picture_id });
        };
        if self.event_loop.is_current() {
            answer();
        } else {
            self.event_loop.deferred_invoke(answer);
        }
    }

    #[cfg(all(test, not(cpp_media_libraries)))]
    fn run(self: Arc<Self>, _: u64, _: CodecID) {
        while let Some(picture) = self.next_picture() {
            let _ = (picture.captured_at, picture.format, &picture.planes);
            self.picture_taken(picture);
        }
    }

    #[cfg(any(not(test), cpp_media_libraries))]
    fn run(self: Arc<Self>, encoder_id: u64, codec_id: CodecID) {
        use ak::time::Duration;
        use libmediadecoders_rust::ffi::FFmpegVideoEncoder;

        let mut encoder: Option<FFmpegVideoEncoder> = None;
        let mut failed_size = None;
        let mut last_captured_at: Option<MonotonicTime> = None;
        let mut keyframe_wanted = true;
        let mut reported_load_error = false;
        let mut reported_encode_error = false;

        while let Some(picture) = self.next_picture() {
            let format = picture.format;
            let size = format.size;
            let mut captured_at = picture.captured_at;
            keyframe_wanted |= picture.as_keyframe;
            if failed_size == Some(size) {
                self.picture_taken(picture);
                continue;
            }
            failed_size = None;
            if encoder.as_ref().is_none_or(|encoder| encoder.size() != size) {
                match FFmpegVideoEncoder::create(codec_id, size, bitrate_for_size(size)) {
                    Ok(new_encoder) => {
                        encoder = Some(new_encoder);
                        keyframe_wanted = true;
                    }
                    Err(error) => {
                        ak::dbgln!(
                            "VideoEncoder: No way to encode {}x{} video in {codec_id}: {}",
                            size.width(),
                            size.height(),
                            error.description()
                        );
                        failed_size = Some(size);
                        encoder = None;
                        self.picture_taken(picture);
                        continue;
                    }
                }
            }

            let current = encoder.as_mut().unwrap();
            let loaded = current.load_picture(size, format.bit_depth, format.subsampling, &picture.planes);
            self.picture_taken(picture);
            if let Err(error) = loaded {
                if !reported_load_error {
                    ak::dbgln!(
                        "VideoEncoder: Dropping frames that can't be encoded in {codec_id}: {}",
                        error.description()
                    );
                    reported_load_error = true;
                }
                continue;
            }

            if let Some(last) = last_captured_at
                && captured_at <= last
            {
                captured_at = last + Duration::from_milliseconds(1);
            }
            last_captured_at = Some(captured_at);
            let timestamp = captured_at - MonotonicTime::default();
            let frame = match current.encode_loaded_picture(timestamp, keyframe_wanted) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(error) => {
                    if !reported_encode_error {
                        ak::dbgln!("VideoEncoder: Encoding failed: {}", error.description());
                        reported_encode_error = true;
                    }
                    // Later frames may depend on an unusable frame.
                    encoder = None;
                    continue;
                }
            };
            keyframe_wanted = false;
            let queue = self.clone();
            self.event_loop.deferred_invoke(move || {
                // A new encoder may already have the same ID.
                if queue.state.lock().unwrap().stopped {
                    return;
                }
                let _ = queue.connection.post(messages::VideoEncoderFrameEncoded {
                    encoder_id,
                    is_keyframe: frame.is_keyframe,
                    captured_at,
                    data: frame.data,
                });
            });
        }
    }
}

// Roughly what other browsers spend on a camera of the same size: 0.7 Mbit/s at 640x360, 2.5 Mbit/s at 1280x720.
#[cfg(any(not(test), cpp_media_libraries))]
fn bitrate_for_size(size: libmedia_rust::gfx::IntSize) -> i32 {
    let pixels = i64::from(size.width()).saturating_mul(i64::from(size.height()));
    pixels.saturating_mul(3).clamp(150_000, 4_000_000) as i32
}
