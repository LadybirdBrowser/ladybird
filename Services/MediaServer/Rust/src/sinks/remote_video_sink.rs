/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::ErrorOr;
use ak::time::Duration;
use libmedia_rust::gfx::Size;
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::media_time::MediaTimeReader;
use libmedia_rust::pipeline_status::{
    PipelineCheckpoint, PipelineResizeHandler, PipelineStateChangeHandler, PipelineStatus,
};
use libmedia_rust::producers::video_producer::{VideoProducer, VideoProducerOutput};
use libmedia_rust::same_object::same_object;
use libmedia_rust::sinks::video_sink::VideoSink;
use libmedia_rust::synchronized_wake_handler::HandlerSlot;
use libmedia_rust::video_frame::{VideoFrame, VideoFramePixels};
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

pub struct LentFrame {
    pub lend_id: u64,
    pub seek_id: u32,
    pub metadata: VideoFrameMetadata,
    pub pixels: VideoFramePixels,
    pub attached_alpha_pixels: Option<VideoFramePixels>,
}

pub struct Delegates {
    // Called from the pump thread, in the order the frames are lent.
    pub send_frame: Box<dyn Fn(LentFrame) + Send + Sync>,
    // Called from the pump thread, after the frames the status follows.
    pub send_status: Box<dyn Fn(PipelineStatus, u32, PipelineCheckpoint) + Send + Sync>,
    pub notify_clock_resumed: Box<dyn Fn() + Send + Sync>,
    // A seek reaches the far-end consumer so that its cached frames are consulted. Unless the frames lent to it
    // could satisfy the seek, the input is seeked before the seek is transmitted, and the consumer's request for
    // the same seek, which passes through the RemoteVideoProducer and across the edge, is then already answered.
    pub transmit_seek: Box<dyn Fn(InvalidateHeldData) + Send + Sync>,
    // Relays a replacement time reader (e.g. after audio is disabled) to the consumer; the initial one rides
    // video_edge_ready.
    pub transmit_time_reader: Box<dyn Fn(&MediaTimeReader) + Send + Sync>,
    pub transmit_ticking: Box<dyn Fn(bool) + Send + Sync>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PublishedStatus {
    status: PipelineStatus,
    seek_id: u32,
    checkpoint: PipelineCheckpoint,
}

struct State {
    input: Option<Arc<dyn VideoProducer>>,
    exit_requested: bool,
    pump_thread_exited: bool,
    wake_pending: bool,
    // The input may still hold what it had for a previous consumer, so it is only peeked once this consumer has started
    // or suspended it, as it would be in process.
    consumer_has_started_input: bool,
    actual_seek_id: u32,
    // A seek the input was given directly, whose request from the consumer has yet to arrive.
    direct_seek_timestamp: Option<Duration>,
    // Still in the input until it has been lent.
    peeked_frame: Option<Arc<VideoFrame>>,
    // Lent again under the next seek's stamp before anything newer is taken from the input.
    frames_to_lend_again: Vec<Arc<VideoFrame>>,
    published_status: Option<PublishedStatus>,
}

// A frame that has been lent, while it has yet to be consumed from the input it was peeked from.
struct UnconsumedLentFrame {
    seek_id: u32,
    input: Weak<dyn VideoProducer>,
}

struct LentFrames {
    lent_frames: BTreeMap<u64, Arc<VideoFrame>>,
    next_lend_id: u64,
}

struct ThreadData {
    delegates: Delegates,

    mutex: Mutex<State>,
    wait_condition: Condvar,

    lent_frames_mutex: Mutex<LentFrames>,
}

// The pump end of a cross-process video edge.
pub struct RemoteVideoSink {
    thread_data: Arc<ThreadData>,

    on_state_changed: HandlerSlot<PipelineStateChangeHandler>,
    on_resize: HandlerSlot<PipelineResizeHandler>,
    // A seek reaches the input directly, ahead of the consumer's request for it, only while the consumer ticks. One
    // that doesn't may leave its suspended input be for the seek.
    consumer_is_ticking: AtomicBool,
}

impl RemoteVideoSink {
    pub const MAX_LENT_FRAME_COUNT: usize = 32;

    pub fn create(delegates: Delegates) -> ErrorOr<Arc<RemoteVideoSink>> {
        let thread_data = Arc::new(ThreadData::new(delegates));
        let sink = Arc::new(RemoteVideoSink::new(thread_data.clone()));
        std::thread::Builder::new()
            .name("Video Pump".into())
            .spawn(move || thread_data.pump_thread_loop())?;
        Ok(sink)
    }

    fn new(thread_data: Arc<ThreadData>) -> Self {
        Self {
            thread_data,
            on_state_changed: HandlerSlot::new(),
            on_resize: HandlerSlot::new(),
            consumer_is_ticking: AtomicBool::new(false),
        }
    }

    // The newest received lend ID is the last one the consumer had seen when it asked for the seek.
    pub fn seek_upstream(
        &self,
        timestamp: Duration,
        invalidate_held_data: InvalidateHeldData,
        newest_received_lend_id: u64,
    ) {
        self.thread_data
            .seek_upstream(timestamp, invalidate_held_data, newest_received_lend_id);
    }

    pub fn report_remote_status(&self, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        self.on_state_changed
            .call(|on_state_changed| on_state_changed(status, checkpoint));
    }

    pub fn report_remote_resize(&self, size: Size<u32>) {
        self.on_resize.call(|on_resize| on_resize(size));
    }

    pub fn start_input(&self) {
        self.thread_data.start_input();
    }

    pub fn suspend_input(&self) {
        self.thread_data.suspend_input();
    }

    // Callable from any thread.
    pub fn release_frame(&self, lend_id: u64) {
        self.thread_data.release_frame(lend_id);
    }

    // The frames already lent stay lent until they are released.
    pub fn stop(&self) {
        self.thread_data.stop();
    }

    pub fn has_lent_frames(&self) -> bool {
        self.thread_data.has_lent_frames()
    }
}

impl Drop for RemoteVideoSink {
    fn drop(&mut self) {
        self.thread_data.request_exit();
    }
}

impl MediaPipelineNode for RemoteVideoSink {}

impl VideoSink for RemoteVideoSink {
    fn connect_input(&self, producer: &Arc<dyn VideoProducer>) -> ErrorOr<()> {
        ThreadData::connect_input(&self.thread_data, producer);
        Ok(())
    }

    fn disconnect_input(&self, producer: &Arc<dyn VideoProducer>) {
        self.thread_data.disconnect_input(producer);
    }

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        if invalidate_held_data == InvalidateHeldData::No && self.consumer_is_ticking.load(Ordering::Relaxed) {
            self.thread_data.seek_input_directly(timestamp);
        }
        self.thread_data.transmit_seek(invalidate_held_data);
    }

    fn notify_clock_resumed(&self) {
        self.thread_data.notify_clock_resumed();
    }

    fn set_ticking(&self, ticking: bool) {
        self.consumer_is_ticking.store(ticking, Ordering::Relaxed);
        self.thread_data.transmit_ticking(ticking);
    }

    fn set_time_reader(&self, time_reader: MediaTimeReader) {
        self.thread_data.transmit_time_reader(&time_reader);
    }

    fn set_state_change_handler(&self, on_state_changed: Option<PipelineStateChangeHandler>) {
        self.on_state_changed.set(on_state_changed);
    }

    fn set_resize_handler(&self, on_resize: Option<PipelineResizeHandler>) {
        self.on_resize.set(on_resize);
    }
}

impl ThreadData {
    fn new(delegates: Delegates) -> Self {
        Self {
            delegates,
            mutex: Mutex::new(State {
                input: None,
                exit_requested: false,
                pump_thread_exited: false,
                wake_pending: false,
                consumer_has_started_input: false,
                actual_seek_id: 0,
                direct_seek_timestamp: None,
                peeked_frame: None,
                frames_to_lend_again: Vec::new(),
                published_status: None,
            }),
            wait_condition: Condvar::new(),
            lent_frames_mutex: Mutex::new(LentFrames {
                lent_frames: BTreeMap::new(),
                next_lend_id: 1,
            }),
        }
    }

    fn connect_input(thread_data: &Arc<ThreadData>, producer: &Arc<dyn VideoProducer>) {
        let weak_thread_data = Arc::downgrade(thread_data);
        producer.set_wake_handler(Some(Box::new(move || {
            if let Some(thread_data) = weak_thread_data.upgrade() {
                thread_data.wake_pump_thread();
            }
        })));
        let mut state = thread_data.mutex.lock().unwrap();
        assert!(state.input.is_none());
        state.input = Some(producer.clone());
        state.wake_pending = true;
        thread_data.wait_condition.notify_all();
    }

    fn disconnect_input(&self, producer: &Arc<dyn VideoProducer>) {
        producer.set_wake_handler(None);
        let mut state = self.mutex.lock().unwrap();
        assert!(state.input.as_ref().is_some_and(|input| same_object(input, producer)));
        state.input = None;
        state.direct_seek_timestamp = None;
    }

    fn notify_clock_resumed(&self) {
        (self.delegates.notify_clock_resumed)();
    }

    fn transmit_seek(&self, invalidate_held_data: InvalidateHeldData) {
        (self.delegates.transmit_seek)(invalidate_held_data);
    }

    fn transmit_time_reader(&self, time_reader: &MediaTimeReader) {
        (self.delegates.transmit_time_reader)(time_reader);
    }

    fn transmit_ticking(&self, ticking: bool) {
        (self.delegates.transmit_ticking)(ticking);
    }

    fn frames_lent_after_holding(
        &self,
        state: &State,
        newest_received_lend_id: u64,
        timestamp: Duration,
    ) -> Vec<Arc<VideoFrame>> {
        // A frame lent again for an earlier seek is lent twice.
        let mut frames: Vec<Arc<VideoFrame>> = Vec::new();
        {
            let lent_frames = self.lent_frames_mutex.lock().unwrap();
            for (lend_id, frame) in &lent_frames.lent_frames {
                if *lend_id <= newest_received_lend_id {
                    continue;
                }
                if !frames.iter().any(|lent_frame| Arc::ptr_eq(lent_frame, frame)) {
                    frames.push(frame.clone());
                }
            }
        }
        frames.sort_by_key(|frame| frame.timestamp());
        let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
            return Vec::new();
        };
        if timestamp < first.timestamp() || timestamp >= last.conservative_end() {
            return Vec::new();
        }

        // The frame still in the input is lent again by taking it from the input.
        frames.retain(|frame| {
            !(frame.end() <= timestamp
                || state
                    .peeked_frame
                    .as_ref()
                    .is_some_and(|peeked_frame| Arc::ptr_eq(frame, peeked_frame)))
        });
        frames
    }

    fn seek_upstream(
        &self,
        timestamp: Duration,
        invalidate_held_data: InvalidateHeldData,
        newest_received_lend_id: u64,
    ) {
        let mut state = self.mutex.lock().unwrap();
        let direct_seek_timestamp = state.direct_seek_timestamp;
        state.direct_seek_timestamp = None;
        let superseded_frames_to_lend_again = std::mem::take(&mut state.frames_to_lend_again);
        state.actual_seek_id = state.actual_seek_id.wrapping_add(1);

        let seek_was_given_directly =
            direct_seek_timestamp == Some(timestamp) && invalidate_held_data == InvalidateHeldData::No;
        if !seek_was_given_directly {
            if invalidate_held_data == InvalidateHeldData::No {
                state.frames_to_lend_again = self.frames_lent_after_holding(&state, newest_received_lend_id, timestamp);
            }
            if state.frames_to_lend_again.is_empty()
                && let Some(input) = &state.input
            {
                input.seek(timestamp, invalidate_held_data);
            }
        }
        state.wake_pending = true;
        self.wait_condition.notify_all();
        // The frames are dropped outside the lock, since releasing their storage may wake their decoder.
        drop(state);
        drop(superseded_frames_to_lend_again);
    }

    fn consumer_may_satisfy_seek_locally(&self, state: &State, timestamp: Duration) -> bool {
        let mut earliest_timestamp: Option<Duration> = None;
        let mut latest_end: Option<Duration> = None;
        let mut include_frame = |frame: &VideoFrame| {
            if earliest_timestamp.is_none_or(|earliest_timestamp| frame.timestamp() < earliest_timestamp) {
                earliest_timestamp = Some(frame.timestamp());
            }
            if latest_end.is_none_or(|latest_end| frame.conservative_end() > latest_end) {
                latest_end = Some(frame.conservative_end());
            }
        };
        {
            let lent_frames = self.lent_frames_mutex.lock().unwrap();
            for frame in lent_frames.lent_frames.values() {
                include_frame(frame);
            }
        }
        if let Some(peeked_frame) = &state.peeked_frame {
            include_frame(peeked_frame);
        }
        let (Some(earliest_timestamp), Some(latest_end)) = (earliest_timestamp, latest_end) else {
            return false;
        };
        if timestamp < earliest_timestamp {
            return false;
        }
        if timestamp < latest_end {
            return true;
        }
        state.published_status.is_some_and(|published_status| {
            published_status.seek_id == state.actual_seek_id && published_status.status == PipelineStatus::EndOfStream
        })
    }

    fn seek_input_directly(&self, timestamp: Duration) {
        let mut state = self.mutex.lock().unwrap();
        let Some(input) = state.input.clone() else {
            return;
        };
        if state.direct_seek_timestamp.is_some() || self.consumer_may_satisfy_seek_locally(&state, timestamp) {
            return;
        }
        // Pumping stops until the consumer's request for this seek arrives, so that no frame of the new position is
        // stamped with the seek before it.
        state.direct_seek_timestamp = Some(timestamp);
        input.seek(timestamp, InvalidateHeldData::No);
    }

    fn start_input(&self) {
        let input = {
            let state = self.mutex.lock().unwrap();
            state.input.clone()
        };
        if let Some(input) = input {
            input.start();
        }
        self.consumer_started_input();
    }

    fn suspend_input(&self) {
        let input = {
            let state = self.mutex.lock().unwrap();
            state.input.clone()
        };
        if let Some(input) = input {
            input.suspend();
        }
        self.consumer_started_input();
    }

    fn consumer_started_input(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.consumer_has_started_input = true;
        state.wake_pending = true;
        self.wait_condition.notify_all();
    }

    fn release_frame(&self, lend_id: u64) {
        // The frame is dropped outside the lock, since releasing its storage may wake its decoder.
        let released_frame = {
            let mut lent_frames = self.lent_frames_mutex.lock().unwrap();
            lent_frames.lent_frames.remove(&lend_id)
        };
        if released_frame.is_none() {
            return;
        }
        drop(released_frame);
        self.wake_pump_thread();
    }

    fn wake_pump_thread(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.wake_pending = true;
        self.wait_condition.notify_all();
    }

    fn request_exit(&self) {
        let (input, frames_to_lend_again) = {
            let mut state = self.mutex.lock().unwrap();
            state.exit_requested = true;
            let input = state.input.take();
            let frames_to_lend_again = std::mem::take(&mut state.frames_to_lend_again);
            state.wake_pending = true;
            self.wait_condition.notify_all();
            (input, frames_to_lend_again)
        };
        drop(frames_to_lend_again);
        if let Some(input) = input {
            input.set_wake_handler(None);
        }
    }

    fn stop(&self) {
        self.request_exit();
        let state = self.mutex.lock().unwrap();
        drop(
            self.wait_condition
                .wait_while(state, |state| !state.pump_thread_exited)
                .unwrap(),
        );
    }

    fn has_lent_frames(&self) -> bool {
        let lent_frames = self.lent_frames_mutex.lock().unwrap();
        !lent_frames.lent_frames.is_empty()
    }

    fn wait_on_pump_thread<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let mut state = self
            .wait_condition
            .wait_while(state, |state| !state.wake_pending && !state.exit_requested)
            .unwrap();
        state.wake_pending = false;
        state
    }

    fn publish_status(&self, status: PublishedStatus) {
        {
            let mut state = self.mutex.lock().unwrap();
            if state.published_status == Some(status) {
                return;
            }
            state.published_status = Some(status);
        }
        (self.delegates.send_status)(status.status, status.seek_id, status.checkpoint);
    }

    #[must_use]
    fn lend_frame(&self, frame: &Arc<VideoFrame>, seek_id: u32) -> bool {
        let pixels = frame.storage().pixels().duplicate();
        let attached_alpha_pixels = frame
            .attached_alpha()
            .map(|attached_alpha| attached_alpha.storage.pixels().duplicate())
            .transpose();
        let (Ok(pixels), Ok(attached_alpha_pixels)) = (pixels, attached_alpha_pixels) else {
            ak::dbgln!("RemoteVideoSink: Not lending a frame whose pixels could not be duplicated");
            return false;
        };

        let lend_id = {
            let mut lent_frames = self.lent_frames_mutex.lock().unwrap();
            let lend_id = lent_frames.next_lend_id;
            lent_frames.next_lend_id = lent_frames.next_lend_id.wrapping_add(1);
            lent_frames.lent_frames.insert(lend_id, frame.clone());
            lend_id
        };

        (self.delegates.send_frame)(LentFrame {
            lend_id,
            seek_id,
            metadata: VideoFrameMetadata::for_frame(frame),
            pixels,
            attached_alpha_pixels,
        });
        true
    }

    fn pump_thread_loop(&self) {
        let mut unconsumed_lent_frame: Option<UnconsumedLentFrame> = None;
        let mut input_checkpoint: PipelineCheckpoint = 0;

        loop {
            if let Some(lent_frame) = &unconsumed_lent_frame {
                let lent_seek_id = lent_frame.seek_id;
                let peeked_frame;
                {
                    let mut state = self.mutex.lock().unwrap();
                    peeked_frame = state.peeked_frame.take();
                    if state.exit_requested {
                        break;
                    }
                    if state.actual_seek_id != lent_seek_id {
                        // A seek was applied since the peek, so the input's head is re-peeked; if unchanged, it is lent
                        // again under the new stamp and the consumer drops the old copy.
                        unconsumed_lent_frame = None;
                        continue;
                    }
                    if state.direct_seek_timestamp.is_some() {
                        drop(state);
                        drop(peeked_frame);
                        let state = self.mutex.lock().unwrap();
                        drop(self.wait_on_pump_thread(state));
                        continue;
                    }
                    if let Some(input) = &state.input
                        && Weak::ptr_eq(&Arc::downgrade(input), &lent_frame.input)
                    {
                        input.consume();
                    }
                }
                drop(peeked_frame);
                self.publish_status(PublishedStatus {
                    status: PipelineStatus::Pending,
                    seek_id: lent_seek_id,
                    checkpoint: input_checkpoint,
                });
                unconsumed_lent_frame = None;
                continue;
            }

            let seek_id;
            let mut frames_to_lend_again;
            let mut peeked_input: Option<Weak<dyn VideoProducer>> = None;
            let mut output = VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Pending,
                checkpoint: 0,
            };
            {
                let mut state = self.mutex.lock().unwrap();
                if state.exit_requested {
                    break;
                }
                seek_id = state.actual_seek_id;
                frames_to_lend_again = std::mem::take(&mut state.frames_to_lend_again);
                if frames_to_lend_again.is_empty() {
                    let may_lend_another_frame = {
                        let lent_frames = self.lent_frames_mutex.lock().unwrap();
                        lent_frames.lent_frames.len() < RemoteVideoSink::MAX_LENT_FRAME_COUNT
                    };
                    if state.input.is_none()
                        || !state.consumer_has_started_input
                        || !may_lend_another_frame
                        || state.direct_seek_timestamp.is_some()
                    {
                        drop(self.wait_on_pump_thread(state));
                        continue;
                    }
                    let input = state.input.as_ref().expect("an input to peek");
                    output = input.peek();
                    peeked_input = Some(Arc::downgrade(input));
                    input_checkpoint = output.checkpoint;
                    if output.status == PipelineStatus::HaveData {
                        state.peeked_frame = output.frame.clone();
                    }
                }
            }

            if !frames_to_lend_again.is_empty() {
                let unsent_frame_index = frames_to_lend_again
                    .iter()
                    .position(|frame| !self.lend_frame(frame, seek_id));
                if let Some(unsent_frame_index) = unsent_frame_index {
                    let mut state = self.mutex.lock().unwrap();
                    if state.actual_seek_id == seek_id && state.frames_to_lend_again.is_empty() {
                        state.frames_to_lend_again = frames_to_lend_again.split_off(unsent_frame_index);
                    }
                    drop(self.wait_on_pump_thread(state));
                    continue;
                }
                self.publish_status(PublishedStatus {
                    status: PipelineStatus::Pending,
                    seek_id,
                    checkpoint: input_checkpoint,
                });
                continue;
            }

            if output.status == PipelineStatus::HaveData {
                let frame = output.frame.take().expect("a frame with the data");
                let was_lent = self.lend_frame(&frame, seek_id);
                drop(frame);
                if !was_lent {
                    let peeked_frame = self.mutex.lock().unwrap().peeked_frame.take();
                    drop(peeked_frame);
                    let state = self.mutex.lock().unwrap();
                    drop(self.wait_on_pump_thread(state));
                    continue;
                }
                unconsumed_lent_frame = Some(UnconsumedLentFrame {
                    seek_id,
                    input: peeked_input.expect("the input that the frame was peeked from"),
                });
                continue;
            }

            self.publish_status(PublishedStatus {
                status: output.status,
                seek_id,
                checkpoint: input_checkpoint,
            });
            let state = self.mutex.lock().unwrap();
            drop(self.wait_on_pump_thread(state));
        }

        let peeked_frame = {
            let mut state = self.mutex.lock().unwrap();
            state.pump_thread_exited = true;
            self.wait_condition.notify_all();
            state.peeked_frame.take()
        };
        drop(peeked_frame);
    }
}

#[cfg(test)]
mod tests;
