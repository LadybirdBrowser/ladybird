/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use crate::invalidate_held_data::InvalidateHeldData;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::media_time::MediaTimeReader;
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus, is_terminal, is_waiting_for_data, resolves_seek};
use crate::producers::video_producer::VideoProducer;
use crate::same_object::same_object;
use crate::sinks::video_sink_ticking::VideoSinkTicking;
use crate::video_frame::VideoFrame;
use ak::error::ErrorOr;
use ak::time::{Duration, MonotonicTime};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::ThreadId;

// What the sink's owner is to do once a call into the sink has returned. The sink never calls its owner, so that the
// owner may call the sink from whatever it does in response. The effects of a call are in the order they came about in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayingVideoSinkEffect {
    // The frames the sink presents changed to this size.
    Resize(Size<u32>),
    // The sink has a new frame to present, or needs its updates to be driven again.
    PresentNeeded,
    // The sink started or stopped ticking, catching up, or having an up-to-date frame.
    FreshnessChanged,
    // The sink's status changed.
    StateChanged {
        status: PipelineStatus,
        checkpoint: PipelineCheckpoint,
    },
    // The sink's status may have changed. The owner posts a task to its event loop that calls
    // dispatch_deferred_status() with this seek ID, and reports the status that it returns, if any.
    DeferStatusDispatch {
        seek_id: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayingVideoSinkUpdateResult {
    pub new_frame_available: bool,
    pub may_require_updates: bool,
    // The effects of this update, after those of earlier calls that have not been taken.
    pub effects: Vec<DisplayingVideoSinkEffect>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayingVideoSinkFrameCounts {
    pub presented: u64,
    pub dropped: u64,
}

impl DisplayingVideoSinkFrameCounts {
    pub fn is_zero(&self) -> bool {
        self.presented == 0 && self.dropped == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeekStatus {
    None,
    // A seek that the sink made to catch its frames up to the clock. A seek from upstream replaces it.
    CatchingUp,
    InProgress,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Freshness {
    is_ticking: bool,
    is_catching_up: bool,
    frame_is_up_to_date: bool,
}

struct State {
    time_reader: MediaTimeReader,
    input: Option<Arc<dyn VideoProducer>>,

    ticking: VideoSinkTicking,
    has_updated_since_ticking_began: bool,
    next_frame: Option<Arc<VideoFrame>>,
    current_frame: Option<Arc<VideoFrame>>,
    cached_frames_are_discontinuous: bool,
    seek_resolution_is_pending_frame_at_target: bool,
    frame_counts: DisplayingVideoSinkFrameCounts,

    seek_status: SeekStatus,

    latest_status: PipelineStatus,
    last_dispatched_status: PipelineStatus,
    input_checkpoint: PipelineCheckpoint,
    last_dispatched_checkpoint: PipelineCheckpoint,
    seek_id: u32,

    last_dispatched_size: Size<u32>,

    reported_freshness: Freshness,
    last_update_may_require_updates: bool,

    effects: Vec<DisplayingVideoSinkEffect>,
}

pub struct DisplayingVideoSink {
    weak_self: Weak<DisplayingVideoSink>,
    owner_thread_id: ThreadId,
    state: Mutex<State>,
    // Set when the input wakes the sink during a call. The call handles the wake as it ends.
    wake_is_pending: AtomicBool,
}

impl MediaPipelineNode for DisplayingVideoSink {}

impl DisplayingVideoSink {
    pub fn try_create(time_reader: MediaTimeReader) -> ErrorOr<Arc<DisplayingVideoSink>> {
        let mut state = State {
            time_reader,
            input: None,
            ticking: VideoSinkTicking::Undecided,
            has_updated_since_ticking_began: false,
            next_frame: None,
            current_frame: None,
            cached_frames_are_discontinuous: false,
            seek_resolution_is_pending_frame_at_target: false,
            frame_counts: DisplayingVideoSinkFrameCounts::default(),
            seek_status: SeekStatus::None,
            latest_status: PipelineStatus::Pending,
            last_dispatched_status: PipelineStatus::Pending,
            input_checkpoint: 0,
            last_dispatched_checkpoint: 0,
            seek_id: 0,
            last_dispatched_size: Size::default(),
            reported_freshness: Freshness::default(),
            last_update_may_require_updates: false,
            effects: Vec::new(),
        };
        state.reported_freshness = state.freshness();
        Ok(Arc::new_cyclic(|weak_self| DisplayingVideoSink {
            weak_self: weak_self.clone(),
            owner_thread_id: std::thread::current().id(),
            state: Mutex::new(state),
            wake_is_pending: AtomicBool::new(false),
        }))
    }

    fn in_call<Result>(&self, call: impl FnOnce(&mut State) -> Result) -> Result {
        self.verify_owner_thread();
        let result = {
            let mut state = self.state.lock().unwrap();
            call(&mut state)
        };
        self.handle_pending_wakes();
        result
    }

    fn verify_owner_thread(&self) {
        assert!(self.owner_thread_id == std::thread::current().id());
    }

    fn handle_wake(&self) {
        self.verify_owner_thread();
        self.wake_is_pending.store(true, Ordering::SeqCst);
        self.handle_pending_wakes();
    }

    fn handle_pending_wakes(&self) {
        loop {
            // The call that holds the state checks for a wake after letting go of the state, so it handles this one.
            let Ok(mut state) = self.state.try_lock() else {
                return;
            };
            if !self.wake_is_pending.swap(false, Ordering::SeqCst) {
                return;
            }
            state.woken_by_input();
        }
    }

    pub fn set_time_reader(&self, time_reader: MediaTimeReader) {
        self.in_call(|state| state.time_reader = time_reader);
    }

    pub fn connect_input(&self, input: &Arc<dyn VideoProducer>) -> ErrorOr<()> {
        self.in_call(|state| {
            assert!(state.input.is_none());
            state.input = Some(input.clone());
            let weak_self = self.weak_self.clone();
            input.set_wake_handler(Some(Box::new(move || {
                if let Some(sink) = weak_self.upgrade() {
                    sink.handle_wake();
                }
            })));
            if state.ticking != VideoSinkTicking::Undecided {
                state.start_input();
                state.report_freshness_if_changed();
            }
        });
        Ok(())
    }

    pub fn disconnect_input(&self, input: &Arc<dyn VideoProducer>) {
        self.in_call(|state| {
            let connected_input = state.input.take().expect("an input to disconnect");
            assert!(same_object(&connected_input, input));
            connected_input.set_wake_handler(None);
        });
    }

    pub fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        self.in_call(|state| {
            state.begin_seek(timestamp, invalidate_held_data, SeekStatus::InProgress);
            state.report_freshness_if_changed();
        });
    }

    pub fn notify_clock_resumed(&self) {
        self.in_call(|state| {
            if state.is_ticking() {
                state.update(MonotonicTime::now());
            }
        });
    }

    pub fn set_ticking(&self, ticking: bool) {
        self.in_call(|state| state.set_ticking(ticking));
    }

    pub fn is_ticking(&self) -> bool {
        self.in_call(|state| state.is_ticking())
    }

    pub fn ticking_is_decided(&self) -> bool {
        self.in_call(|state| state.ticking != VideoSinkTicking::Undecided)
    }

    // Seeks the input to the clock's time if the current frame doesn't show it, whether or not the sink is ticking.
    pub fn catch_up_to_clock(&self) {
        self.in_call(State::catch_up_to_clock);
    }

    // A catch-up that waits for data keeps the last frame shown until the data arrives, so it is not waited for.
    pub fn is_catching_up(&self) -> bool {
        self.in_call(|state| state.is_catching_up())
    }

    pub fn is_seeking(&self) -> bool {
        self.in_call(|state| state.seek_status != SeekStatus::None)
    }

    // Whether the frame may change if it is ticked.
    pub fn frame_is_up_to_date(&self) -> bool {
        self.in_call(|state| state.frame_is_up_to_date())
    }

    pub fn update(&self, now: MonotonicTime) -> DisplayingVideoSinkUpdateResult {
        let (new_frame_available, may_require_updates) = self.in_call(|state| state.update(now));
        DisplayingVideoSinkUpdateResult {
            new_frame_available,
            may_require_updates,
            effects: self.take_effects(),
        }
    }

    // The effects of the calls into the sink, and of the wakes from its input, since they were last taken.
    #[must_use]
    pub fn take_effects(&self) -> Vec<DisplayingVideoSinkEffect> {
        self.in_call(|state| std::mem::take(&mut state.effects))
    }

    // The status to report for a DeferStatusDispatch effect, unless a seek has begun since, or the status has been
    // reported already.
    #[must_use]
    pub fn dispatch_deferred_status(&self, seek_id: u32) -> Option<(PipelineStatus, PipelineCheckpoint)> {
        self.in_call(|state| {
            if seek_id != state.seek_id {
                return None;
            }
            state.take_latest_state_if_changed()
        })
    }

    pub fn current_frame(&self) -> Option<Arc<VideoFrame>> {
        self.in_call(|state| state.current_frame.clone())
    }

    pub fn take_frame_counts(&self) -> DisplayingVideoSinkFrameCounts {
        self.in_call(|state| std::mem::take(&mut state.frame_counts))
    }

    fn state_for_drop(&mut self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for DisplayingVideoSink {
    fn drop(&mut self) {
        let input = self.state_for_drop().input.take();
        if let Some(input) = input {
            input.set_wake_handler(None);
        }
    }
}

impl State {
    fn is_ticking(&self) -> bool {
        self.ticking == VideoSinkTicking::Yes
    }

    fn is_catching_up(&self) -> bool {
        self.seek_status == SeekStatus::CatchingUp && self.latest_status != PipelineStatus::Blocked
    }

    fn frame_is_up_to_date(&self) -> bool {
        self.is_ticking() && self.has_updated_since_ticking_began && !self.is_catching_up()
    }

    fn woken_by_input(&mut self) {
        let Some(input) = self.input.clone() else {
            return;
        };
        let output = input.peek();
        self.input_checkpoint = output.checkpoint;
        if output.status == PipelineStatus::Suspended {
            self.next_frame = None;
            // A ticking sink's update resumes the input if the time is moving, and reports the suspension otherwise.
            if self.is_ticking() {
                self.update(MonotonicTime::now());
                return;
            }
            self.latest_status = PipelineStatus::Suspended;
            self.dispatch_latest_state_if_changed();
            self.report_freshness_if_changed();
            return;
        }
        // Update the sink to dispatch a status if we're still resolving a seek or waiting for data. If we're not, avoid
        // the update so that we don't count dropped frames due to the decoder waiting for room while we're not
        // consuming frames.
        let status_may_change = {
            if self.seek_status != SeekStatus::None || self.seek_resolution_is_pending_frame_at_target {
                true
            } else {
                is_waiting_for_data(self.latest_status)
            }
        };
        if !self.is_ticking() && !status_may_change {
            return;
        }
        self.update(MonotonicTime::now());
    }

    fn start_input(&mut self) {
        assert!(self.ticking != VideoSinkTicking::Undecided);
        let input = self.input.clone().expect("an input to start");
        if !self.is_ticking() {
            input.suspend();
            return;
        }
        self.next_frame = None;
        self.latest_status = PipelineStatus::Pending;
        self.seek_status = SeekStatus::CatchingUp;
        self.seek_resolution_is_pending_frame_at_target = true;
        input.seek(self.time_reader.current_time(), InvalidateHeldData::No);
        input.start();
    }

    fn input_status_is(&self, status: PipelineStatus) -> bool {
        self.input.as_ref().is_some_and(|input| input.peek().status == status)
    }

    fn begin_seek(&mut self, timestamp: Duration, invalidate_held_data: InvalidateHeldData, seek_status: SeekStatus) {
        assert!(seek_status != SeekStatus::None);
        self.seek_id = self.seek_id.wrapping_add(1);
        self.latest_status = PipelineStatus::Pending;
        self.last_dispatched_status = PipelineStatus::Pending;
        self.seek_resolution_is_pending_frame_at_target = true;

        // The input is seeked to the current time when ticking starts. Don't seek and possibly unsuspend the input yet.
        if self.ticking == VideoSinkTicking::Undecided {
            return;
        }

        // If the sink isn't ticking, don't unsuspend the input unnecessarily. Let it catch up later. Data that the seek
        // invalidates may be what the current frame shows, so the seek replaces the frame then.
        if seek_status == SeekStatus::InProgress
            && invalidate_held_data == InvalidateHeldData::No
            && !self.is_ticking()
            && self.input_status_is(PipelineStatus::Suspended)
        {
            self.next_frame = None;
            self.seek_status = SeekStatus::None;
            self.seek_resolution_is_pending_frame_at_target = false;
            self.latest_status = PipelineStatus::Suspended;
            self.defer_latest_status_dispatch();
            return;
        }

        let can_resolve_seek_within_cached_frames = 'can_resolve: {
            if invalidate_held_data == InvalidateHeldData::Yes {
                break 'can_resolve false;
            }
            if self.seek_status != SeekStatus::None {
                break 'can_resolve false;
            }
            if self.cached_frames_are_discontinuous {
                break 'can_resolve false;
            }
            if self.input_status_is(PipelineStatus::Suspended) {
                break 'can_resolve false;
            }
            let mut available_start = Duration::max();
            let mut available_end = Duration::min();
            let mut include_frame = |frame: &Option<Arc<VideoFrame>>| {
                let Some(frame) = frame else {
                    return;
                };
                available_start = available_start.min(frame.timestamp());
                available_end = available_end.max(frame.conservative_end());
            };
            include_frame(&self.current_frame);
            include_frame(&self.next_frame);

            if timestamp < available_start {
                break 'can_resolve false;
            }
            if timestamp < available_end {
                break 'can_resolve true;
            }
            self.input_status_is(PipelineStatus::EndOfStream)
        };

        if can_resolve_seek_within_cached_frames {
            self.update(MonotonicTime::now());
            return;
        }

        if let Some(input) = &self.input {
            input.seek(timestamp, invalidate_held_data);
        }
        self.seek_status = seek_status;
        self.next_frame = None;
    }

    fn take_latest_state_if_changed(&mut self) -> Option<(PipelineStatus, PipelineCheckpoint)> {
        if self.latest_status == self.last_dispatched_status && self.input_checkpoint == self.last_dispatched_checkpoint
        {
            return None;
        }
        self.last_dispatched_status = self.latest_status;
        self.last_dispatched_checkpoint = self.input_checkpoint;
        Some((self.latest_status, self.input_checkpoint))
    }

    fn dispatch_latest_state_if_changed(&mut self) {
        if let Some((status, checkpoint)) = self.take_latest_state_if_changed() {
            self.effects
                .push(DisplayingVideoSinkEffect::StateChanged { status, checkpoint });
        }
    }

    // Dispatches with a deferred invoke to avoid reentrancy. This prevents a seek from resolving while an update or a
    // seek is being processed.
    fn defer_latest_status_dispatch(&mut self) {
        if self.latest_status == self.last_dispatched_status && self.input_checkpoint == self.last_dispatched_checkpoint
        {
            return;
        }
        self.effects
            .push(DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id: self.seek_id });
    }

    fn update(&mut self, now: MonotonicTime) -> (bool, bool) {
        let Some(input) = self.input.clone() else {
            return (false, false);
        };
        if self.ticking == VideoSinkTicking::Undecided {
            return (false, false);
        }
        if self.is_ticking() {
            self.has_updated_since_ticking_began = true;
        }

        let time_state = self.time_reader.time_state(now);
        let current_time = time_state.time;
        let mut new_frame_available = false;
        let mut passed_frame_count: u64 = 0;
        let mut last_passed_frame_was_late = false;
        let mut last_passed_timestamp: Option<Duration> = None;
        if let Some(current_frame) = &self.current_frame {
            last_passed_timestamp = Some(current_frame.timestamp());
        }

        let mut last_status = PipelineStatus::Pending;
        let mut seek_resolved_during_this_update = false;
        let mut presented_frame_size = None;
        loop {
            let next_frame = match &self.next_frame {
                Some(next_frame) => next_frame.clone(),
                None => {
                    let output = input.peek();
                    last_status = output.status;
                    self.input_checkpoint = output.checkpoint;
                    let Some(frame) = output.frame else {
                        if is_terminal(last_status) && self.seek_status != SeekStatus::None {
                            self.seek_status = SeekStatus::None;
                            new_frame_available = true;
                        }
                        break;
                    };
                    self.next_frame = Some(frame.clone());
                    input.consume();
                    frame
                }
            };
            if self.seek_status != SeekStatus::None && resolves_seek(last_status) {
                self.current_frame = None;
                last_passed_timestamp = None;
                self.seek_status = SeekStatus::None;
                seek_resolved_during_this_update = true;
                new_frame_available = true;
            }
            if self.seek_status != SeekStatus::None {
                break;
            }
            if next_frame.timestamp() > current_time {
                break;
            }

            if last_passed_timestamp.is_some_and(|last_passed_timestamp| last_passed_timestamp > next_frame.timestamp())
            {
                self.next_frame = None;
                continue;
            }

            // Skip presenting frames that are late, unless we're resolving a seek. Seeks should always resolve with a
            // frame regardless of whether it is late.
            if !seek_resolved_during_this_update && current_time > next_frame.conservative_end() {
                let next = input.peek();
                last_status = next.status;
                self.input_checkpoint = next.checkpoint;
                if !is_terminal(last_status) {
                    // A passed frame stays on screen until the next one replaces it.
                    let due_frame = next
                        .frame
                        .filter(|frame| last_status == PipelineStatus::HaveData && frame.timestamp() <= current_time);
                    if let Some(due_frame) = due_frame {
                        if !self.seek_resolution_is_pending_frame_at_target {
                            passed_frame_count = passed_frame_count.wrapping_add(1);
                            last_passed_frame_was_late = true;
                        }
                        last_passed_timestamp = Some(next_frame.timestamp());
                        self.next_frame = Some(due_frame);
                        input.consume();
                        self.cached_frames_are_discontinuous = true;
                        continue;
                    }
                    if last_status != PipelineStatus::HaveData {
                        break;
                    }
                }
            }
            presented_frame_size = Some(next_frame.size());
            self.next_frame = None;
            last_passed_timestamp = Some(next_frame.timestamp());
            self.current_frame = Some(next_frame);
            self.cached_frames_are_discontinuous = false;
            new_frame_available = true;
            if self.seek_resolution_is_pending_frame_at_target {
                passed_frame_count = 1;
            } else {
                passed_frame_count = passed_frame_count.wrapping_add(1);
            }
            last_passed_frame_was_late = false;
        }

        if let Some(frame_size) = presented_frame_size
            && frame_size != self.last_dispatched_size
        {
            self.last_dispatched_size = frame_size;
            self.effects.push(DisplayingVideoSinkEffect::Resize(frame_size));
        }

        if last_passed_frame_was_late {
            self.frame_counts.dropped = self.frame_counts.dropped.wrapping_add(passed_frame_count);
        } else {
            self.frame_counts.presented = self.frame_counts.presented.wrapping_add(passed_frame_count);
        }

        let mut status_to_dispatch = last_status;

        if let Some(current_frame) = &self.current_frame
            && self.seek_status == SeekStatus::None
        {
            let mut current_frame_end = current_frame.conservative_end();
            if is_terminal(last_status) || self.seek_resolution_is_pending_frame_at_target {
                current_frame_end = current_frame.end();
            }
            if current_time < current_frame_end {
                status_to_dispatch = PipelineStatus::HaveData;
            }
        }

        if self
            .next_frame
            .as_ref()
            .is_some_and(|next_frame| next_frame.timestamp() > current_time)
        {
            status_to_dispatch = PipelineStatus::HaveData;
        }

        if resolves_seek(status_to_dispatch) {
            self.seek_resolution_is_pending_frame_at_target = false;
        }

        if last_status == PipelineStatus::Suspended {
            let time_is_changing = time_state.is_advancing || self.seek_status != SeekStatus::None;
            if time_is_changing {
                self.next_frame = None;
                if self.seek_status == SeekStatus::None {
                    self.seek_status = SeekStatus::CatchingUp;
                }
                self.seek_resolution_is_pending_frame_at_target = true;
                input.seek(current_time, InvalidateHeldData::No);
                status_to_dispatch = PipelineStatus::Pending;
            } else {
                status_to_dispatch = PipelineStatus::Suspended;
            }
        }

        if new_frame_available {
            self.effects.push(DisplayingVideoSinkEffect::PresentNeeded);
        }

        self.latest_status = status_to_dispatch;
        self.defer_latest_status_dispatch();

        let may_require_updates =
            !is_terminal(status_to_dispatch) && (time_state.is_advancing || self.seek_status != SeekStatus::None);

        // Whoever drives our updates stops once we no longer require them, so ask for a present to restart them.
        let updates_were_stopped = !self.last_update_may_require_updates;
        self.last_update_may_require_updates = may_require_updates;
        if may_require_updates && updates_were_stopped && !new_frame_available {
            self.effects.push(DisplayingVideoSinkEffect::PresentNeeded);
        }

        self.report_freshness_if_changed();
        (new_frame_available, may_require_updates)
    }

    fn set_ticking(&mut self, ticking: bool) {
        let new_ticking = if ticking {
            VideoSinkTicking::Yes
        } else {
            VideoSinkTicking::No
        };
        let previous_ticking = std::mem::replace(&mut self.ticking, new_ticking);
        if previous_ticking == new_ticking {
            return;
        }
        if ticking {
            self.has_updated_since_ticking_began = false;
        }
        if previous_ticking == VideoSinkTicking::Undecided {
            if self.input.is_some() {
                self.start_input();
            }
        } else if ticking {
            self.catch_up_to_clock();
        }
        self.report_freshness_if_changed();
    }

    fn freshness(&self) -> Freshness {
        Freshness {
            is_ticking: self.is_ticking(),
            is_catching_up: self.is_catching_up(),
            frame_is_up_to_date: self.frame_is_up_to_date(),
        }
    }

    fn report_freshness_if_changed(&mut self) {
        let freshness = self.freshness();
        if freshness == self.reported_freshness {
            return;
        }
        self.reported_freshness = freshness;
        self.effects.push(DisplayingVideoSinkEffect::FreshnessChanged);
    }

    fn catch_up_to_clock(&mut self) {
        if self.ticking == VideoSinkTicking::Undecided || self.seek_status != SeekStatus::None {
            return;
        }
        let current_time = self.time_reader.current_time();

        // Don't request a seek to the same frame, or we'll wake upstream while suspended for no reason.
        if self
            .current_frame
            .as_ref()
            .is_some_and(|current_frame| current_frame.contains_timestamp(current_time))
        {
            return;
        }

        self.begin_seek(current_time, InvalidateHeldData::No, SeekStatus::CatchingUp);
        self.report_freshness_if_changed();
    }
}

#[cfg(test)]
mod tests;
