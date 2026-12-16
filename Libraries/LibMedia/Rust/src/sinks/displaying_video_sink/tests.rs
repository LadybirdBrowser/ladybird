/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::IntSize;
use crate::media_clock::MediaClock;
use crate::monotonic_media_clock::MonotonicMediaClock;
use crate::producers::remote_video_producer::{Delegates, RemoteVideoProducer};
use crate::subsampling::Subsampling;
use crate::test_support::{
    ScriptedVideoProducer, create_test_frame, create_test_frame_pixels, create_test_frame_with_release_callback,
};
use crate::video_frame_metadata::VideoFrameMetadata;
use crate::video_frame_pool::{VideoFrameReleaseCallback, VideoFrameStorage, create_received_video_frame};
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::sync::atomic::AtomicUsize;

// Does with a sink's effects what the sink's owner does: it keeps count of them, and dispatches a deferred status
// from a task of its event loop.
struct SinkOwner {
    sink: Arc<DisplayingVideoSink>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
    dispatched_statuses: Arc<Mutex<Vec<PipelineStatus>>>,
    dispatched_checkpoints: Arc<Mutex<Vec<PipelineCheckpoint>>>,
    freshness_change_count: AtomicUsize,
}

impl SinkOwner {
    fn new(sink: &Arc<DisplayingVideoSink>) -> Self {
        Self {
            sink: sink.clone(),
            event_loop: ManuallyPumpedEventLoop::create(),
            dispatched_statuses: Arc::default(),
            dispatched_checkpoints: Arc::default(),
            freshness_change_count: AtomicUsize::new(0),
        }
    }

    fn apply(&self, effects: Vec<DisplayingVideoSinkEffect>) {
        for effect in effects {
            match effect {
                DisplayingVideoSinkEffect::Resize(_) | DisplayingVideoSinkEffect::PresentNeeded => {}
                DisplayingVideoSinkEffect::FreshnessChanged => {
                    self.freshness_change_count.fetch_add(1, Ordering::SeqCst);
                }
                DisplayingVideoSinkEffect::StateChanged { status, checkpoint } => {
                    self.dispatched_statuses.lock().unwrap().push(status);
                    self.dispatched_checkpoints.lock().unwrap().push(checkpoint);
                }
                DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id } => {
                    let weak_sink = Arc::downgrade(&self.sink);
                    let dispatched_statuses = self.dispatched_statuses.clone();
                    let dispatched_checkpoints = self.dispatched_checkpoints.clone();
                    self.event_loop.handle().deferred_invoke(move || {
                        let Some(sink) = weak_sink.upgrade() else {
                            return;
                        };
                        if let Some((status, checkpoint)) = sink.dispatch_deferred_status(seek_id) {
                            dispatched_statuses.lock().unwrap().push(status);
                            dispatched_checkpoints.lock().unwrap().push(checkpoint);
                        }
                    });
                }
            }
        }
    }

    // Applies the effects of the calls made since the last time, as the owner does once each call returns.
    fn apply_effects(&self) {
        self.apply(self.sink.take_effects());
    }

    fn update(&self, now: MonotonicTime) -> DisplayingVideoSinkUpdateResult {
        let mut result = self.sink.update(now);
        self.apply(std::mem::take(&mut result.effects));
        result
    }

    fn pump(&self) {
        self.apply_effects();
        self.event_loop.pump();
    }

    fn dispatched_statuses(&self) -> Vec<PipelineStatus> {
        self.dispatched_statuses.lock().unwrap().clone()
    }

    fn clear_dispatched_statuses(&self) {
        self.apply_effects();
        self.dispatched_statuses.lock().unwrap().clear();
    }

    fn dispatched_checkpoints(&self) -> Vec<PipelineCheckpoint> {
        self.dispatched_checkpoints.lock().unwrap().clone()
    }

    fn clear_dispatched_checkpoints(&self) {
        self.apply_effects();
        self.dispatched_checkpoints.lock().unwrap().clear();
    }

    fn freshness_change_count(&self) -> usize {
        self.apply_effects();
        self.freshness_change_count.load(Ordering::SeqCst)
    }
}

fn as_input(producer: &Arc<ScriptedVideoProducer>) -> Arc<dyn VideoProducer> {
    producer.clone()
}

// A frame as the consumer receives it, which counts its release.
fn create_received_frame(timestamp: Duration, on_release: Option<VideoFrameReleaseCallback>) -> Arc<VideoFrame> {
    let metadata = VideoFrameMetadata {
        timestamp,
        duration: Duration::from_milliseconds(100),
        size: IntSize::new(2, 2),
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    };
    create_received_video_frame(&metadata, create_test_frame_pixels(), None, 1, on_release).unwrap()
}

fn make_consumer_delegates(upstream_seeks: &Arc<AtomicUsize>) -> Delegates {
    let upstream_seeks = upstream_seeks.clone();
    Delegates {
        request_start: Box::new(|| {}),
        request_suspend: Box::new(|| {}),
        request_seek: Box::new(move |_, _, _| {
            upstream_seeks.fetch_add(1, Ordering::SeqCst);
        }),
    }
}

#[test]
fn seek_resolving_frame_is_presented_even_when_stale() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    // The producer resolves the seek with a frame that covers the target, but whose presentation
    // interval has already passed relative to the clock.
    sink.seek(Duration::from_milliseconds(900), InvalidateHeldData::No);
    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(900),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );

    let result = sink.update(MonotonicTime::now());
    assert!(result.new_frame_available);

    let current_frame = sink.current_frame();
    assert!(current_frame.is_some());
    assert_eq!(current_frame.unwrap().timestamp(), Duration::from_milliseconds(900));
}

#[test]
fn suspension_wake_releases_the_prefetched_frame() {
    let freed_slots = Arc::new(AtomicUsize::new(0));
    let create_counted_frame = |timestamp: Duration, duration: Duration| {
        let freed_slots = freed_slots.clone();
        create_test_frame_with_release_callback(
            timestamp,
            duration,
            Some(Box::new(move || {
                freed_slots.fetch_add(1, Ordering::SeqCst);
            })),
        )
    };
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    // Present the frame covering the current time, leaving the following frame prefetched.
    producer.append_output(
        Some(create_counted_frame(
            Duration::from_milliseconds(1000),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    producer.append_output(
        Some(create_counted_frame(
            Duration::from_milliseconds(1033),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    let result = sink.update(MonotonicTime::now());
    assert!(result.new_frame_available);
    assert_eq!(freed_slots.load(Ordering::SeqCst), 0);

    // The suspension wake must release the prefetched frame's slot while keeping the displayed frame.
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    assert_eq!(freed_slots.load(Ordering::SeqCst), 1);

    // Ticking past the prefetched frame's timestamp must not present it after the suspension.
    clock.seek(Duration::from_milliseconds(1040));
    let result = sink.update(MonotonicTime::now());
    assert!(!result.new_frame_available);
    let current_frame = sink.current_frame();
    assert!(current_frame.is_some());
    assert_eq!(current_frame.unwrap().timestamp(), Duration::from_milliseconds(1000));
}

#[test]
fn updates_are_required_until_the_clock_stops_and_frames_are_presented() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    // A seek in flight keeps updates required while the clock is stopped.
    sink.seek(Duration::from_milliseconds(1000), InvalidateHeldData::No);
    assert!(sink.update(MonotonicTime::now()).may_require_updates);

    // Resolving the seek with a presentable frame leaves nothing due at the stopped clock.
    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1000),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    let result = sink.update(MonotonicTime::now());
    assert!(result.new_frame_available);
    assert!(!result.may_require_updates);

    // A running clock requires updates regardless of pending frames.
    clock.resume();
    assert!(sink.update(MonotonicTime::now()).may_require_updates);

    clock.pause();
    assert!(!sink.update(MonotonicTime::now()).may_require_updates);
}

#[test]
fn paused_sink_before_its_first_frame_stays_suspended() {
    let clock = MonotonicMediaClock::try_create().unwrap();

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    // The first frame starts after the paused time, so the seek resolves with nothing to present yet.
    sink.seek(Duration::zero(), InvalidateHeldData::No);
    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(40),
            Duration::from_milliseconds(40),
        )),
        PipelineStatus::HaveData,
        0,
    );
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert!(!owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert!(sink.current_frame().is_none());
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::HaveData]);

    // A suspension while paused must not be undone, since no frame is due until the clock moves.
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    let seek_count_at_suspension = producer.seek_count();
    for _ in 0..3 {
        assert!(!owner.update(MonotonicTime::now()).may_require_updates);
    }
    assert_eq!(producer.seek_count(), seek_count_at_suspension);

    // Once the clock advances, the sink needs its frame again and resumes the input.
    clock.resume();
    owner.update(MonotonicTime::now());
    assert_eq!(producer.seek_count(), seek_count_at_suspension + 1);
}

#[test]
fn seek_within_the_displayed_frame_resumes_a_suspended_input() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1000),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();

    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();

    let seek_count_before_seek = producer.seek_count();
    owner.clear_dispatched_statuses();
    sink.seek(Duration::from_milliseconds(1010), InvalidateHeldData::No);
    owner.pump();
    assert_eq!(producer.seek_count(), seek_count_before_seek + 1);
    assert!(owner.dispatched_statuses().is_empty());
}

#[test]
fn held_late_frame_waiting_on_input_reports_pending() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1000),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1033),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::HaveData]);

    // The clock passes the held frame while the input has nothing after it, so the sink is waiting for data.
    clock.seek(Duration::from_milliseconds(1100));
    owner.clear_dispatched_statuses();
    assert!(!owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::Pending]);
}

#[test]
fn seek_past_the_cached_frames_waits_for_the_frame_at_the_target() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1000),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1033),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();

    // The target lies after the cached frames end, but before the later one's conservative end.
    clock.seek(Duration::from_milliseconds(1080));
    owner.clear_dispatched_statuses();
    sink.seek(Duration::from_milliseconds(1080), InvalidateHeldData::No);
    owner.pump();
    assert!(owner.dispatched_statuses().is_empty());

    producer.append_output(
        Some(create_test_frame(
            Duration::from_milliseconds(1066),
            Duration::from_milliseconds(33),
        )),
        PipelineStatus::HaveData,
        0,
    );
    producer.wake();
    owner.pump();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1066)
    );
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::HaveData]);
}

#[test]
fn frames_passed_while_waiting_on_a_late_frame_are_counted_as_dropped() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // Both frames are late, and the second waits for a frame after it to replace it.
    clock.seek(Duration::from_milliseconds(1200));
    for timestamp in [1040, 1080] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    assert!(!sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 0);
    assert_eq!(frame_counts.dropped, 1);
    assert!(sink.take_frame_counts().is_zero());
}

#[test]
fn frame_past_its_duration_is_presented_until_the_next_frame_is_due() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // With reordered frames, a container can give a frame a duration of a single tick, although the frame after it
    // isn't due for another 40ms.
    clock.seek(Duration::from_milliseconds(1060));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1040),
        Duration::from_milliseconds(1),
    ));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1080),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1040)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 1);
    assert_eq!(frame_counts.dropped, 0);
}

#[test]
fn frames_passed_by_an_update_landing_on_time_are_counted_as_presented() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(4),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // Updates spaced further apart than the frames make the oldest ones late, but the frame landed on is on time.
    clock.seek(Duration::from_milliseconds(1016));
    for timestamp in [1004, 1008, 1012, 1016] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(4),
        ));
    }
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1016)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 4);
    assert_eq!(frame_counts.dropped, 0);
}

#[test]
fn frames_passed_by_a_seek_within_the_cached_frames_are_not_counted() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    // A long frame followed by a short one, so that a seek within the long one's conservative end lands after the
    // short one's.
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(100),
    ));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1100),
        Duration::from_milliseconds(10),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert_eq!(sink.take_frame_counts().presented, 1);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1110),
        Duration::from_milliseconds(40),
    ));
    clock.seek(Duration::from_milliseconds(1120));
    sink.seek(Duration::from_milliseconds(1120), InvalidateHeldData::No);
    owner.pump();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1110)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 1);
    assert_eq!(frame_counts.dropped, 0);
}

#[test]
fn resuming_ticking_seeks_past_frames_held_behind_the_clock() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    let seeks_before_resuming = producer.seek_count();

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1040),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // The displayed frame still covers the clock, so there is nothing to skip.
    sink.set_ticking(false);
    sink.set_ticking(true);
    assert_eq!(producer.seek_count(), seeks_before_resuming);

    sink.set_ticking(false);
    clock.seek(Duration::from_milliseconds(1200));
    sink.set_ticking(true);
    assert_eq!(producer.seek_count(), seeks_before_resuming + 1);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1200),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1200)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 1);
    assert_eq!(frame_counts.dropped, 0);
}

// A sink that is not ticking reports its input's suspension at once, while the status of its last update is still
// waiting to be dispatched. That status is older than the suspension, so it must not be dispatched after it.
#[test]
fn a_suspension_is_not_followed_by_the_status_it_replaced() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    sink.set_ticking(false);

    producer.append_output(None, PipelineStatus::Blocked, 0);
    let _ = owner.update(MonotonicTime::now());

    producer.consume();
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();

    assert!(!owner.dispatched_statuses().is_empty());
    if !owner.dispatched_statuses().is_empty() {
        assert_eq!(*owner.dispatched_statuses().last().unwrap(), PipelineStatus::Suspended);
    }
}

// A sink reports its status in a deferred task, so a wake can arrive before that report is dispatched. The sink is
// already presenting a frame by then, and must not take further frames while it is not ticking.
#[test]
fn wakes_before_a_status_is_dispatched_leave_frames_held_behind_the_clock() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    sink.set_ticking(false);
    clock.seek(Duration::from_milliseconds(1200));
    for timestamp in [1040, 1080, 1120, 1160] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    producer.wake();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );
    assert!(sink.take_frame_counts().is_zero());
    owner.pump();
}

#[test]
fn wakes_while_not_ticking_leave_frames_held_behind_the_clock() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert_eq!(sink.take_frame_counts().presented, 1);

    sink.set_ticking(false);
    clock.seek(Duration::from_milliseconds(1200));
    for timestamp in [1040, 1080, 1120, 1160] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    producer.wake();
    owner.pump();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );
    assert!(sink.take_frame_counts().is_zero());

    let seeks_before_resuming = producer.seek_count();
    sink.set_ticking(true);
    assert_eq!(producer.seek_count(), seeks_before_resuming + 1);
}

#[test]
fn seek_while_not_ticking_resolves_once_a_frame_covers_the_target() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();

    sink.set_ticking(false);
    clock.seek(Duration::from_milliseconds(1200));
    owner.clear_dispatched_statuses();
    sink.seek(Duration::from_milliseconds(1200), InvalidateHeldData::No);

    // The first frame back falls short of the target, so the seek stays pending.
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1120),
        Duration::from_milliseconds(40),
    ));
    producer.wake();
    owner.pump();
    assert!(owner.dispatched_statuses().is_empty());

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1160),
        Duration::from_milliseconds(80),
    ));
    producer.wake();
    owner.pump();
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1160)
    );
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::HaveData]);
}

#[test]
fn frames_passed_catching_up_after_resuming_from_suspension_are_not_counted() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();
    assert_eq!(sink.take_frame_counts().presented, 1);

    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();

    // A running clock makes the update resume the input with a seek.
    clock.seek(Duration::from_milliseconds(2000));
    clock.resume();
    let seeks_before_resuming = producer.seek_count();
    owner.update(MonotonicTime::now());
    assert_eq!(producer.seek_count(), seeks_before_resuming + 1);
    producer.consume();

    // The clock passes the frame at the target before it arrives, and the following frames trail behind it.
    clock.seek(Duration::from_milliseconds(2100));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(2000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    owner.pump();

    clock.seek(Duration::from_milliseconds(2200));
    for timestamp in [2040, 2080] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    owner.update(MonotonicTime::now());
    owner.pump();

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(2200),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(2200)
    );
    assert_eq!(sink.take_frame_counts().dropped, 0);
}

#[test]
fn frames_replaced_within_an_update_are_presented_when_the_last_one_is_on_time() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // Both frames are due and neither is late, so the update passes over the first.
    clock.seek(Duration::from_milliseconds(1090));
    for timestamp in [1040, 1080] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1080)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 2);
    assert_eq!(frame_counts.dropped, 0);
}

#[test]
fn frames_passed_for_a_late_frame_ending_the_stream_are_counted_as_presented() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // A long frame that is still on time is replaced by a short one that is already late, but is presented because
    // the stream ends after it.
    clock.seek(Duration::from_milliseconds(1150));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1040),
        Duration::from_milliseconds(100),
    ));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1100),
        Duration::from_milliseconds(10),
    ));
    producer.append_output(None, PipelineStatus::EndOfStream, 0);
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1100)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 2);
    assert_eq!(frame_counts.dropped, 0);
}

#[test]
fn frames_out_of_order_with_a_passed_frame_are_not_counted() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(sink.take_frame_counts().presented, 1);

    // The frame at 1020 follows the current frame, but precedes the late frame skipped before it.
    clock.seek(Duration::from_milliseconds(1200));
    for timestamp in [1040, 1020, 1180] {
        producer.append_frame(create_test_frame(
            Duration::from_milliseconds(timestamp),
            Duration::from_milliseconds(40),
        ));
    }
    assert!(sink.update(MonotonicTime::now()).new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1180)
    );
    let frame_counts = sink.take_frame_counts();
    assert_eq!(frame_counts.presented, 2);
    assert_eq!(frame_counts.dropped, 0);
}

// The input reaching its end leaves the last frame on screen until its interval ends, and only an update after that
// can report the end of the stream.
#[test]
fn updates_are_required_until_the_last_frame_finishes_presenting() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));

    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    sink.seek(Duration::from_milliseconds(1000), InvalidateHeldData::No);
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(100),
    ));
    producer.append_output(None, PipelineStatus::EndOfStream, 0);
    assert!(sink.update(MonotonicTime::now()).new_frame_available);

    clock.resume();
    assert!(sink.update(MonotonicTime::now()).may_require_updates);

    clock.seek(Duration::from_milliseconds(1200));
    assert!(!sink.update(MonotonicTime::now()).may_require_updates);
}

// Until the sink knows whether it ticks, starting its input either way could be wrong, so it holds the input and any
// seeks back and reports that it is waiting, which keeps the clock from starting.
#[test]
fn undecided_sink_leaves_its_input_unstarted() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();

    clock.seek(Duration::from_milliseconds(500));
    sink.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);
    let _ = owner.update(MonotonicTime::now());
    owner.pump();
    assert!(!sink.is_ticking());
    assert_eq!(producer.start_count(), 0);
    assert_eq!(producer.suspend_count(), 0);
    assert_eq!(producer.seek_count(), 0);
    assert!(owner.dispatched_statuses().is_empty());

    sink.set_ticking(true);
    assert_eq!(producer.start_count(), 1);
    assert_eq!(producer.suspend_count(), 0);
    assert_eq!(producer.seek_count(), 1);
}

#[test]
fn sink_first_decided_not_to_tick_suspends_its_input() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.seek(Duration::zero(), InvalidateHeldData::No);

    sink.set_ticking(false);
    assert_eq!(producer.start_count(), 0);
    assert_eq!(producer.suspend_count(), 1);
    assert_eq!(producer.seek_count(), 0);

    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::Suspended]);

    // Playing on while unticked leaves the input suspended.
    clock.resume();
    sink.notify_clock_resumed();
    assert_eq!(producer.seek_count(), 0);

    // Ticking resumes the input at the current time.
    sink.set_ticking(true);
    assert_eq!(producer.seek_count(), 1);
}

// A sink that is connected after its ticking was decided starts its input right away.
#[test]
fn sink_decided_before_connecting_starts_its_input_on_connect() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let ticking_sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    ticking_sink.set_ticking(true);
    let ticking_producer = ScriptedVideoProducer::create();
    ticking_sink.connect_input(&as_input(&ticking_producer)).unwrap();
    assert_eq!(ticking_producer.start_count(), 1);
    assert_eq!(ticking_producer.seek_count(), 1);

    let unticked_sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    unticked_sink.set_ticking(false);
    let unticked_producer = ScriptedVideoProducer::create();
    unticked_sink.connect_input(&as_input(&unticked_producer)).unwrap();
    assert_eq!(unticked_producer.suspend_count(), 1);
    assert_eq!(unticked_producer.seek_count(), 0);
}

// Seeking a sink that isn't ticking would otherwise wake its suspended input only to decode frames that nothing shows.
#[test]
fn unticked_sink_resolves_a_seek_without_waking_its_suspended_input() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    assert!(owner.update(MonotonicTime::now()).new_frame_available);
    producer.append_output(None, PipelineStatus::Suspended, 0);
    sink.set_ticking(false);
    producer.wake();
    owner.pump();
    let seeks_before = producer.seek_count();

    owner.clear_dispatched_statuses();
    clock.seek(Duration::zero());
    sink.seek(Duration::zero(), InvalidateHeldData::No);
    owner.pump();
    assert_eq!(producer.seek_count(), seeks_before);
    assert_eq!(owner.dispatched_statuses(), [PipelineStatus::Suspended]);
    // The frame from before the seek stays until the sink catches up.
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );

    sink.set_ticking(true);
    assert_eq!(producer.seek_count(), seeks_before + 1);
    assert_eq!(producer.last_seek_timestamp(), Some(Duration::zero()));
}

// The frame a sink keeps may show data that a seek invalidates, so such a seek reaches the input even when it isn't
// ticking.
#[test]
fn unticked_sink_passes_on_a_seek_that_invalidates_held_data() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    producer.append_frame(create_test_frame(Duration::zero(), Duration::from_milliseconds(40)));
    let _ = owner.update(MonotonicTime::now());
    producer.append_output(None, PipelineStatus::Suspended, 0);
    sink.set_ticking(false);
    producer.wake();
    owner.pump();

    let seeks_before = producer.seek_count();
    sink.seek(Duration::zero(), InvalidateHeldData::Yes);
    assert_eq!(producer.seek_count(), seeks_before + 1);
}

#[test]
fn frame_is_up_to_date_once_a_ticking_sink_has_caught_up() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    assert!(!sink.frame_is_up_to_date());

    // A sink that has just begun ticking has yet to bring its frame to the clock, even once it has updated.
    sink.set_ticking(true);
    assert!(!sink.frame_is_up_to_date());
    let _ = sink.update(MonotonicTime::now());
    assert!(!sink.frame_is_up_to_date());
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    let _ = sink.update(MonotonicTime::now());
    assert!(sink.frame_is_up_to_date());

    // A seek from upstream leaves the frame from before it, which is up to date until the seek resolves.
    sink.seek(Duration::from_milliseconds(3000), InvalidateHeldData::No);
    assert!(sink.frame_is_up_to_date());
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(3000),
        Duration::from_milliseconds(40),
    ));
    clock.seek(Duration::from_milliseconds(3000));
    let _ = sink.update(MonotonicTime::now());
    assert!(sink.frame_is_up_to_date());

    sink.set_ticking(false);
    assert!(!sink.frame_is_up_to_date());

    // Catching up to a clock that moved while the sink wasn't ticking takes a seek of the sink's own.
    clock.seek(Duration::from_milliseconds(5000));
    sink.set_ticking(true);
    let _ = sink.update(MonotonicTime::now());
    assert!(!sink.frame_is_up_to_date());
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(5000),
        Duration::from_milliseconds(40),
    ));
    let _ = sink.update(MonotonicTime::now());
    assert!(sink.frame_is_up_to_date());
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(5000)
    );

    // A clock that stays within the frame needs no catching up.
    sink.set_ticking(false);
    sink.set_ticking(true);
    let _ = sink.update(MonotonicTime::now());
    assert!(sink.frame_is_up_to_date());
}

// A screenshot catches a sink up to its clock without ticking it.
#[test]
fn unticked_sink_catches_up_to_its_clock_on_request() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(false);
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();

    // Paused at a time the sink has no frame for, nothing but a request makes it seek.
    clock.seek(Duration::from_milliseconds(2000));
    let _ = owner.update(MonotonicTime::now());
    assert_eq!(producer.seek_count(), 0);

    sink.catch_up_to_clock();
    assert_eq!(producer.seek_count(), 1);
    assert!(sink.is_catching_up());

    producer.consume();
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(2000),
        Duration::from_milliseconds(40),
    ));
    producer.wake();
    owner.pump();
    assert!(!sink.is_catching_up());
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(2000)
    );
    assert!(!sink.frame_is_up_to_date());

    // A frame that already shows the clock's time needs no seek.
    sink.catch_up_to_clock();
    assert_eq!(producer.seek_count(), 1);
    assert!(!sink.is_catching_up());
}

#[test]
fn sink_reports_changes_to_its_freshness() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();

    // An undecided sink and an unticked one are equally behind the clock.
    sink.set_ticking(false);
    assert_eq!(owner.freshness_change_count(), 0);

    // Ticking starts a catch-up, and the frame is up to date once that is done.
    clock.seek(Duration::from_milliseconds(1000));
    sink.set_ticking(true);
    assert_eq!(owner.freshness_change_count(), 1);
    assert!(sink.is_catching_up());
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    producer.wake();
    owner.pump();
    assert!(sink.frame_is_up_to_date());
    assert_eq!(owner.freshness_change_count(), 2);

    sink.set_ticking(true);
    assert_eq!(owner.freshness_change_count(), 2);
    sink.set_ticking(false);
    assert_eq!(owner.freshness_change_count(), 3);
}

// A blocked catch-up isn't counted as catching up, so an input that suspends during it changes the sink's freshness.
#[test]
fn sink_reports_its_freshness_when_its_input_suspends_during_a_blocked_catch_up() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(false);
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();

    clock.seek(Duration::from_milliseconds(2000));
    sink.catch_up_to_clock();
    producer.consume();
    producer.append_output(None, PipelineStatus::Blocked, 0);
    producer.wake();
    owner.pump();
    assert!(!sink.is_catching_up());

    let changes_before_suspending = owner.freshness_change_count();
    producer.consume();
    producer.append_output(None, PipelineStatus::Suspended, 0);
    producer.wake();
    owner.pump();
    assert!(sink.is_catching_up());
    assert_eq!(owner.freshness_change_count(), changes_before_suspending + 1);
}

#[test]
fn sink_reconnected_to_a_new_input_takes_its_frames() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let first_producer = ScriptedVideoProducer::create();
    let first_input = as_input(&first_producer);
    sink.connect_input(&first_input).unwrap();
    sink.set_ticking(true);

    // The frame after the current one waits in the sink until the clock reaches it.
    first_producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    first_producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1040),
        Duration::from_milliseconds(40),
    ));
    let _ = sink.update(MonotonicTime::now());
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1000)
    );
    assert!(sink.frame_is_up_to_date());
    sink.disconnect_input(&first_input);

    // The new input starts with a catch-up, which the sink reports.
    let owner = SinkOwner::new(&sink);
    let second_producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&second_producer)).unwrap();
    assert!(!sink.frame_is_up_to_date());
    assert_eq!(owner.freshness_change_count(), 1);
    let frame = create_test_frame(Duration::from_milliseconds(1000), Duration::from_milliseconds(40));
    second_producer.append_frame(frame.clone());
    let _ = owner.update(MonotonicTime::now());
    assert!(!sink.is_catching_up());
    assert!(Arc::ptr_eq(&sink.current_frame().unwrap(), &frame));
    owner.pump();
}

// A catch-up that the previous input left blocked says nothing about the new input's catch-up.
#[test]
fn sink_reconnected_after_a_blocked_catch_up_catches_up_its_new_input() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let first_producer = ScriptedVideoProducer::create();
    let first_input = as_input(&first_producer);
    sink.connect_input(&first_input).unwrap();
    sink.set_ticking(true);
    first_producer.append_output(None, PipelineStatus::Blocked, 0);
    let _ = owner.update(MonotonicTime::now());
    assert!(!sink.is_catching_up());
    sink.disconnect_input(&first_input);

    let second_producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&second_producer)).unwrap();
    assert!(sink.is_catching_up());
    assert!(!sink.frame_is_up_to_date());

    second_producer.append_frame(create_test_frame(
        Duration::from_milliseconds(1000),
        Duration::from_milliseconds(40),
    ));
    let _ = owner.update(MonotonicTime::now());
    assert!(!sink.is_catching_up());
    assert!(sink.frame_is_up_to_date());
    owner.pump();
}

// Data that has yet to arrive holds a catch-up up indefinitely, so the frame from before it counts as up to date.
#[test]
fn catch_up_that_waits_for_data_leaves_the_frame_up_to_date() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    producer.append_frame(create_test_frame(Duration::zero(), Duration::from_milliseconds(40)));
    let _ = owner.update(MonotonicTime::now());
    assert!(sink.frame_is_up_to_date());

    sink.set_ticking(false);
    clock.seek(Duration::from_milliseconds(3000));
    sink.set_ticking(true);
    assert!(sink.is_catching_up());
    assert!(!sink.frame_is_up_to_date());

    producer.append_output(None, PipelineStatus::Blocked, 0);
    producer.wake();
    owner.pump();
    assert!(!sink.is_catching_up());
    assert!(sink.frame_is_up_to_date());
    assert_eq!(sink.current_frame().unwrap().timestamp(), Duration::zero());
}

// A sink that stops ticking dispatches its input's statuses directly, which can overtake a status that an earlier
// update left to be dispatched later. The later one must not report the earlier checkpoint after the newer one.
#[test]
fn deferred_status_does_not_report_an_older_checkpoint() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    owner.pump();
    owner.clear_dispatched_checkpoints();

    producer.append_output(None, PipelineStatus::Suspended, 1);
    let _ = owner.update(MonotonicTime::now());

    sink.set_ticking(false);
    producer.consume();
    producer.append_output(None, PipelineStatus::Suspended, 2);
    producer.wake();
    owner.pump();
    assert_eq!(owner.dispatched_checkpoints(), [2]);
}

// The clock resuming reaches a sink as a wake from its consumer. If the consumer suspended while the clock stood still,
// that wake is the sink's only chance to resume it, or no frame is shown again.
#[test]
fn sink_resumes_a_suspended_consumer_when_the_clock_resumes() {
    let upstream_seeks = Arc::new(AtomicUsize::new(0));
    let consumer = RemoteVideoProducer::create(make_consumer_delegates(&upstream_seeks));
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = SinkOwner::new(&sink);
    let input: Arc<dyn VideoProducer> = consumer.clone();
    sink.connect_input(&input).unwrap();
    sink.set_ticking(true);
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 1);

    consumer.receive_frame(1, 1, create_received_frame(Duration::zero(), None));
    assert!(sink.current_frame().is_some());

    consumer.receive_status(PipelineStatus::Suspended, 1, 0);
    owner.pump();
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 1);

    clock.resume();
    consumer.notify_clock_resumed();
    assert_eq!(upstream_seeks.load(Ordering::SeqCst), 2);
    sink.disconnect_input(&input);
}

// The sink's owner calls the sink while it applies the sink's effects, for example to read the current frame and the
// frame counts when a present is needed. No call into the sink is in progress then, so none of them can deadlock.
#[test]
fn the_owner_may_call_the_sink_from_every_effect() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);
    producer.append_output(
        Some(create_test_frame(Duration::zero(), Duration::from_milliseconds(40))),
        PipelineStatus::HaveData,
        0,
    );

    let result = sink.update(MonotonicTime::now());
    assert_eq!(
        result.effects,
        [
            DisplayingVideoSinkEffect::FreshnessChanged,
            DisplayingVideoSinkEffect::Resize(Size::new(2, 2)),
            DisplayingVideoSinkEffect::PresentNeeded,
            DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id: 0 },
            DisplayingVideoSinkEffect::FreshnessChanged,
        ]
    );
    for effect in result.effects {
        assert!(sink.current_frame().is_some());
        let _ = sink.take_frame_counts();
        let _ = sink.frame_is_up_to_date();
        let nested_result = sink.update(MonotonicTime::now());
        assert!(!nested_result.new_frame_available);
        if let DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id } = effect {
            assert_eq!(
                sink.dispatch_deferred_status(seek_id),
                Some((PipelineStatus::HaveData, 0))
            );
            assert_eq!(sink.dispatch_deferred_status(seek_id), None);
        }
    }
}

fn create_test_frame_of_size(timestamp: Duration, size: Size<u32>) -> Arc<VideoFrame> {
    let storage = Arc::new(VideoFrameStorage::new(create_test_frame_pixels(), 0, None));
    Arc::new(VideoFrame::new(
        timestamp,
        Duration::from_milliseconds(40),
        size,
        8,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        storage,
        None,
    ))
}

// The owner is told of the size of the frames that are presented, and a late frame that is passed over is not one.
#[test]
fn a_late_frame_that_is_passed_over_does_not_resize() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1000));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame_of_size(
        Duration::from_milliseconds(1000),
        Size::new(2, 2),
    ));
    let result = sink.update(MonotonicTime::now());
    assert!(
        result
            .effects
            .contains(&DisplayingVideoSinkEffect::Resize(Size::new(2, 2)))
    );

    clock.seek(Duration::from_milliseconds(1200));
    producer.append_frame(create_test_frame_of_size(
        Duration::from_milliseconds(1040),
        Size::new(4, 4),
    ));
    producer.append_frame(create_test_frame_of_size(
        Duration::from_milliseconds(1180),
        Size::new(2, 2),
    ));
    let result = sink.update(MonotonicTime::now());
    assert!(result.new_frame_available);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1180)
    );
    assert!(
        !result
            .effects
            .iter()
            .any(|effect| matches!(effect, DisplayingVideoSinkEffect::Resize(_)))
    );
}

// A frame that is replaced by a later due frame in the same update is never shown, so the owner is told only of the
// size of the later frame.
#[test]
fn a_frame_replaced_within_one_update_does_not_resize() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    clock.seek(Duration::from_milliseconds(1045));
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.set_ticking(true);

    producer.append_frame(create_test_frame_of_size(
        Duration::from_milliseconds(1000),
        Size::new(2, 2),
    ));
    producer.append_frame(create_test_frame_of_size(
        Duration::from_milliseconds(1040),
        Size::new(4, 4),
    ));
    let result = sink.update(MonotonicTime::now());
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(1040)
    );
    let resizes: Vec<_> = result
        .effects
        .iter()
        .filter(|effect| matches!(effect, DisplayingVideoSinkEffect::Resize(_)))
        .collect();
    assert_eq!(resizes, [&DisplayingVideoSinkEffect::Resize(Size::new(4, 4))]);
}

// An input that wakes the sink from within the sink's call into it is not called back into: the wake is handled once
// the call that was in progress has finished.
#[test]
fn a_wake_from_within_a_call_into_the_input_is_handled_after_the_call() {
    struct WakingProducer {
        inner: Arc<ScriptedVideoProducer>,
    }

    impl MediaPipelineNode for WakingProducer {}

    impl VideoProducer for WakingProducer {
        fn start(&self) {
            self.inner.start();
        }
        fn suspend(&self) {
            self.inner.suspend();
        }
        fn peek(&self) -> crate::producers::video_producer::VideoProducerOutput {
            self.inner.peek()
        }
        fn consume(&self) {
            self.inner.consume();
        }
        fn set_wake_handler(&self, handler: Option<crate::pipeline_status::PipelineWakeHandler>) {
            self.inner.set_wake_handler(handler);
        }
        fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
            self.inner.seek(timestamp, invalidate_held_data);
            self.inner.append_output(
                Some(create_test_frame(timestamp, Duration::from_milliseconds(40))),
                PipelineStatus::HaveData,
                0,
            );
            self.inner.wake();
        }
    }

    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let scripted_producer = ScriptedVideoProducer::create();
    let producer: Arc<dyn VideoProducer> = Arc::new(WakingProducer {
        inner: scripted_producer.clone(),
    });
    sink.connect_input(&producer).unwrap();
    sink.set_ticking(true);
    assert_eq!(scripted_producer.seek_count(), 1);
    assert!(sink.current_frame().is_some());

    clock.seek(Duration::from_milliseconds(500));
    sink.seek(Duration::from_milliseconds(500), InvalidateHeldData::Yes);
    assert_eq!(scripted_producer.seek_count(), 2);
    assert_eq!(
        sink.current_frame().unwrap().timestamp(),
        Duration::from_milliseconds(500)
    );
    sink.disconnect_input(&producer);
}
