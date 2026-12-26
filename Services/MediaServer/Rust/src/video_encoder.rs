/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::ClientConnection;
use crate::live_picture_source::{LatestPicture, LivePictureSource, Picture};
use ak::time::MonotonicTime;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::codec_id::CodecID;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, Weak};

#[derive(Default)]
struct State {
    picture_available: bool,
    keyframe_requested: bool,
    stopped: bool,
}

struct Queue {
    source: Weak<LatestPicture>,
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
        source: Option<&Rc<LivePictureSource>>,
        connection: Arc<ClientConnection>,
        event_loop: EventLoopHandle,
    ) -> Rc<Self> {
        let queue = Arc::new(Queue {
            source: source.map(|source| Arc::downgrade(source.latest())).unwrap_or_default(),
            state: Mutex::default(),
            wake: Condvar::new(),
            connection,
            event_loop,
        });
        let encoder = Rc::new(Self { queue: queue.clone() });
        let Some(source) = source else {
            return encoder;
        };
        source.add_encoder(&encoder);
        let worker = queue.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("VideoEncoder".into())
            .spawn(move || worker.run(id, codec_id))
        {
            ak::dbgln!("VideoEncoder: Unable to start encoder thread: {error}");
            queue.state.lock().unwrap().stopped = true;
        }
        encoder
    }

    pub(crate) fn picture_available(&self) {
        self.queue.state.lock().unwrap().picture_available = true;
        self.queue.wake.notify_one();
    }

    pub(crate) fn request_keyframe(&self) {
        self.queue.state.lock().unwrap().keyframe_requested = true;
        self.queue.wake.notify_one();
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        self.queue.state.lock().unwrap().stopped = true;
        self.queue.wake.notify_one();
    }
}

impl Queue {
    fn next_picture(&self, last_sequence: &mut Option<u64>) -> Option<(Picture, bool)> {
        let mut state = self.state.lock().unwrap();
        loop {
            while !state.stopped && !state.picture_available && !state.keyframe_requested {
                state = self.wake.wait(state).unwrap();
            }
            if state.stopped {
                return None;
            }
            state.picture_available = false;
            let as_keyframe = std::mem::take(&mut state.keyframe_requested);
            let Some(mut picture) = self.source.upgrade()?.lock().unwrap().clone() else {
                continue;
            };
            // The source may have advanced again before the thread woke up.
            if as_keyframe {
                picture.captured_at = MonotonicTime::now();
            } else if Some(picture.sequence) == *last_sequence {
                continue;
            }
            *last_sequence = Some(picture.sequence);
            return Some((picture, as_keyframe));
        }
    }

    #[cfg(all(test, not(cpp_media_libraries)))]
    fn run(self: Arc<Self>, _: u64, _: CodecID) {
        let mut last_sequence = None;
        while let Some((picture, _)) = self.next_picture(&mut last_sequence) {
            let _ = (picture.format, picture.storage, &self.connection, &self.event_loop);
        }
    }

    #[cfg(any(not(test), cpp_media_libraries))]
    fn run(self: Arc<Self>, encoder_id: u64, codec_id: CodecID) {
        use crate::ipc_types::media_client::messages;
        use ak::time::Duration;
        use libmediadecoders_rust::ffi::FFmpegVideoEncoder;

        let mut encoder: Option<FFmpegVideoEncoder> = None;
        let mut failed_size = None;
        let mut last_captured_at: Option<MonotonicTime> = None;
        let mut keyframe_wanted = true;
        let mut reported_load_error = false;
        let mut reported_encode_error = false;

        let mut last_sequence = None;
        while let Some((picture, as_keyframe)) = self.next_picture(&mut last_sequence) {
            let format = picture.format;
            let size = format.size;
            let mut captured_at = picture.captured_at;
            keyframe_wanted |= as_keyframe;
            if failed_size == Some(size) {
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
                        continue;
                    }
                }
            }

            let current = encoder.as_mut().unwrap();
            let Ok(planes) = picture.storage.pixel_buffer().unwrap().map_read_only() else {
                if !reported_load_error {
                    ak::dbgln!("VideoEncoder: Unable to map the picture");
                    reported_load_error = true;
                }
                continue;
            };
            let loaded = current.load_picture(size, format.bit_depth, format.subsampling, format.cicp, &planes);
            drop(planes);
            drop(picture);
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
                if queue.state.lock().unwrap().stopped || queue.source.strong_count() == 0 {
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
