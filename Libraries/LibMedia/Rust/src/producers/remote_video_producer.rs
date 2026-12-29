/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::invalidate_held_data::InvalidateHeldData;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler};
use crate::producers::video_producer::{VideoProducer, VideoProducerOutput};
use crate::synchronized_wake_handler::SynchronizedWakeHandler;
use crate::video_frame::VideoFrame;
use ak::format::write_debug_line;
use ak::time::Duration;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub struct Delegates {
    pub request_start: Box<dyn Fn() + Send + Sync>,
    pub request_suspend: Box<dyn Fn() + Send + Sync>,
    pub request_seek: Box<dyn Fn(Duration, InvalidateHeldData, u64) + Send + Sync>,
}

#[derive(Clone, Copy)]
struct ReceivedStatus {
    status: PipelineStatus,
    seek_id: u32,
}

#[derive(Default)]
struct State {
    has_stopped_consuming: bool,

    expected_seek_id: u32,
    newest_received_lend_id: u64,
    // Received under the expected seek, oldest first.
    queued_frames: VecDeque<Arc<VideoFrame>>,
    status: Option<ReceivedStatus>,
    // Checkpoints are independent of seeks, so the newest one received under any seek is passed on.
    checkpoint: PipelineCheckpoint,
}

// The consumer end of a cross-process video edge.
pub struct RemoteVideoProducer {
    delegates: Delegates,
    state: Mutex<State>,
    wake_handler: SynchronizedWakeHandler,
}

impl RemoteVideoProducer {
    // A frame arriving past this is released.
    pub const MAX_QUEUED_FRAME_COUNT: usize = 32;

    pub fn create(delegates: Delegates) -> Arc<Self> {
        Arc::new(Self {
            delegates,
            state: Mutex::new(State::default()),
            wake_handler: SynchronizedWakeHandler::new(),
        })
    }

    pub fn stop_consuming(&self) {
        let stale_frames = {
            let mut state = self.state.lock().unwrap();
            state.has_stopped_consuming = true;
            std::mem::take(&mut state.queued_frames)
        };
        drop(stale_frames);
    }

    // Dropping the frame releases it back to the sink.
    pub fn receive_frame(&self, lend_id: u64, seek_id: u32, frame: Arc<VideoFrame>) {
        {
            let mut state = self.state.lock().unwrap();
            state.newest_received_lend_id = state.newest_received_lend_id.max(lend_id);
            if state.has_stopped_consuming || seek_id != state.expected_seek_id {
                drop(state);
                drop(frame);
                return;
            }
            if state.queued_frames.len() >= Self::MAX_QUEUED_FRAME_COUNT {
                drop(state);
                write_debug_line(format_args!(
                    "RemoteVideoProducer: Releasing a frame received past the limit of {} queued frames",
                    Self::MAX_QUEUED_FRAME_COUNT
                ));
                drop(frame);
                return;
            }
            state.queued_frames.push_back(frame);
        }
        self.wake_handler.dispatch();
    }

    pub fn receive_status(&self, status: PipelineStatus, seek_id: u32, checkpoint: PipelineCheckpoint) {
        let mut stale_frames = VecDeque::new();
        {
            let mut state = self.state.lock().unwrap();
            if state.has_stopped_consuming {
                return;
            }
            state.checkpoint = state.checkpoint.max(checkpoint);
            state.status = Some(ReceivedStatus { status, seek_id });

            // A suspended producer has let go of its decoder, and resuming seeks past the frames it lent anyway.
            if status == PipelineStatus::Suspended && seek_id == state.expected_seek_id {
                stale_frames = std::mem::take(&mut state.queued_frames);
            }
        }
        drop(stale_frames);
        self.wake_handler.dispatch();
    }

    pub fn notify_clock_resumed(&self) {
        if self.state.lock().unwrap().has_stopped_consuming {
            return;
        }
        self.wake_handler.dispatch();
    }

    fn has_end_of_stream_status(state: &State) -> bool {
        state.status.is_some_and(|status| {
            status.seek_id == state.expected_seek_id && status.status == PipelineStatus::EndOfStream
        })
    }

    fn can_satisfy_seek_locally(state: &State, timestamp: Duration) -> bool {
        let (Some(first), Some(last)) = (state.queued_frames.front(), state.queued_frames.back()) else {
            return false;
        };
        if timestamp < first.timestamp() {
            return false;
        }
        if timestamp < last.conservative_end() {
            return true;
        }
        Self::has_end_of_stream_status(state)
    }
}

impl MediaPipelineNode for RemoteVideoProducer {}

impl VideoProducer for RemoteVideoProducer {
    fn start(&self) {
        (self.delegates.request_start)();
    }

    fn suspend(&self) {
        (self.delegates.request_suspend)();
    }

    fn peek(&self) -> VideoProducerOutput {
        let state = self.state.lock().unwrap();
        if state.has_stopped_consuming {
            return VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Pending,
                checkpoint: state.checkpoint,
            };
        }
        if let Some(frame) = state.queued_frames.front() {
            return VideoProducerOutput {
                frame: Some(frame.clone()),
                status: PipelineStatus::HaveData,
                checkpoint: state.checkpoint,
            };
        }
        let Some(status) = state.status.filter(|status| status.seek_id == state.expected_seek_id) else {
            return VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Pending,
                checkpoint: state.checkpoint,
            };
        };
        VideoProducerOutput {
            frame: None,
            status: status.status,
            checkpoint: state.checkpoint,
        }
    }

    fn consume(&self) {
        let consumed_frame = {
            let mut state = self.state.lock().unwrap();
            if state.has_stopped_consuming || state.queued_frames.is_empty() {
                return;
            }
            state.queued_frames.pop_front().unwrap()
        };
        drop(consumed_frame);
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.wake_handler.set(handler);
    }

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        let (stale_frames, newest_received_lend_id) = {
            let mut state = self.state.lock().unwrap();
            if state.has_stopped_consuming {
                return;
            }
            if invalidate_held_data == InvalidateHeldData::No && Self::can_satisfy_seek_locally(&state, timestamp) {
                return;
            }

            // Released only after the request, so that the sink hears of the seek before their storage is decoded into
            // again.
            let stale_frames = std::mem::take(&mut state.queued_frames);
            state.expected_seek_id = state.expected_seek_id.wrapping_add(1);
            (stale_frames, state.newest_received_lend_id)
        };
        (self.delegates.request_seek)(timestamp, invalidate_held_data, newest_received_lend_id);
        drop(stale_frames);
    }
}

#[cfg(test)]
pub(crate) mod tests;
