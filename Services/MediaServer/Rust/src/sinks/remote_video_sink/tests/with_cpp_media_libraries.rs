/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::registry::install_video_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::producers::decoded_video_producer::DecodedVideoProducer;
use crate::tests::streams::load_test_file;
use ak::time::MonotonicTime;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::pipeline_status::PipelineWakeHandler;
use libmedia_rust::producers::remote_video_producer::{self, RemoteVideoProducer};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder_registry::VideoDecoderSet;
use libmedia_rust::video_frame_pool::create_received_video_frame;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicUsize};

const TEST_CLIP: &str = "big_buck_bunny_5s.webm";

// The installed decoders belong to the process, so each test that decodes holds this for as long as it runs.
fn install_test_video_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
    installed_decoders
}

fn make_decoder(event_loop: &Arc<ManuallyPumpedEventLoop>, path: &str) -> Arc<DecodedVideoProducer> {
    let stream: Arc<dyn MediaStream> = load_test_file(path);
    let demuxer = libmedia_rust::demuxer_registry::create_demuxer(&stream).unwrap();
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());
    DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap()
}

// Forwards to another producer, recording what the first peek of it saw.
struct FirstPeekRecordingVideoProducer {
    inner: Arc<dyn VideoProducer>,
    first_peeked_status: Mutex<Option<PipelineStatus>>,
}

impl FirstPeekRecordingVideoProducer {
    fn create(inner: Arc<dyn VideoProducer>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            first_peeked_status: Mutex::new(None),
        })
    }

    fn first_peeked_status(&self) -> Option<PipelineStatus> {
        *self.first_peeked_status.lock().unwrap()
    }
}

impl MediaPipelineNode for FirstPeekRecordingVideoProducer {}

#[cfg(cpp_media_libraries)]
impl VideoProducer for FirstPeekRecordingVideoProducer {
    fn start(&self) {
        self.inner.start();
    }

    fn suspend(&self) {
        self.inner.suspend();
    }

    fn peek(&self) -> VideoProducerOutput {
        let output = self.inner.peek();
        let mut first_peeked_status = self.first_peeked_status.lock().unwrap();
        if first_peeked_status.is_none() {
            *first_peeked_status = Some(output.status);
        }
        output
    }

    fn consume(&self) {
        self.inner.consume();
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.inner.set_wake_handler(handler);
    }

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        self.inner.seek(timestamp, invalidate_held_data);
    }
}

fn decode_reference_timestamps(path: &str) -> Vec<Duration> {
    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder = make_decoder(&event_loop, path);
    decoder.start();

    let mut timestamps = Vec::new();
    let time_limit = TimeLimit::start();
    while !time_limit.has_passed() {
        let output = decoder.peek();
        if output.status == PipelineStatus::HaveData {
            timestamps.push(output.frame.unwrap().timestamp());
            decoder.consume();
            continue;
        }
        if output.status == PipelineStatus::EndOfStream {
            return timestamps;
        }
        event_loop.pump();
    }
    panic!("Reference decode timed out");
}

struct StatusMessage {
    status: PipelineStatus,
    seek_id: u32,
    checkpoint: PipelineCheckpoint,
}

enum Message {
    LentFrame(LentFrame),
    Status(StatusMessage),
}

struct PostedMessage {
    message: Message,
    post_time: MonotonicTime,
}

#[derive(Default)]
struct VideoEdgeTestHarnessState {
    pending_messages: Vec<PostedMessage>,
    signaled: bool,
}

// Bridges the two ends of the edge the way the IPC connection does. The sink's pump thread queues its messages, which
// the consumer's thread delivers in order, since RemoteVideoProducer is single-threaded; the consumer's delegates
// drive the sink directly.
#[derive(Default)]
struct VideoEdgeTestHarness {
    sink: OnceLock<Arc<RemoteVideoSink>>,
    consumer: OnceLock<Arc<RemoteVideoProducer>>,

    mutex: Mutex<VideoEdgeTestHarnessState>,
    signal: Condvar,
    // Messages are delivered only once they are this old, the way they take a while to cross between processes.
    delivery_delay: Duration,
    // Holds the consumer's suspension back from the pump until the test sends it, as it would be crossing processes.
    holds_suspension_requests: AtomicBool,
    has_held_suspension_request: AtomicBool,
}

impl VideoEdgeTestHarness {
    fn create() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn create_with_delivery_delay(delivery_delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            delivery_delay,
            ..Self::default()
        })
    }

    fn sink(&self) -> &Arc<RemoteVideoSink> {
        self.sink.get().unwrap()
    }

    fn consumer(&self) -> &Arc<RemoteVideoProducer> {
        self.consumer.get().unwrap()
    }

    fn post(&self, message: Message) {
        let mut state = self.mutex.lock().unwrap();
        state.pending_messages.push(PostedMessage {
            message,
            post_time: MonotonicTime::now(),
        });
        state.signaled = true;
        self.signal.notify_all();
    }

    fn wake(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.signaled = true;
        self.signal.notify_all();
    }

    fn deliver_messages(self: &Arc<Self>) {
        let mut messages = Vec::new();
        {
            let mut state = self.mutex.lock().unwrap();
            let mut deliverable_count = 0;
            let now = MonotonicTime::now();
            while deliverable_count < state.pending_messages.len()
                && now - state.pending_messages[deliverable_count].post_time >= self.delivery_delay
            {
                deliverable_count += 1;
            }
            for posted_message in state.pending_messages.drain(..deliverable_count) {
                messages.push(posted_message.message);
            }
        }
        for message in messages {
            match message {
                Message::LentFrame(lent_frame) => {
                    let weak = Arc::downgrade(self);
                    let lend_id = lent_frame.lend_id;
                    let release = move || {
                        if let Some(harness) = weak.upgrade() {
                            harness.sink().release_frame(lend_id);
                        }
                    };
                    let frame = create_received_video_frame(
                        &lent_frame.metadata,
                        lent_frame.pixels,
                        lent_frame.attached_alpha_pixels,
                        1,
                        Some(Box::new(release)),
                    )
                    .unwrap();
                    self.consumer()
                        .receive_frame(lent_frame.lend_id, lent_frame.seek_id, frame);
                }
                Message::Status(status) => {
                    self.consumer()
                        .receive_status(status.status, status.seek_id, status.checkpoint);
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConsumerStart {
    Running,
    Suspended,
}

fn wire_full_node(harness: &Arc<VideoEdgeTestHarness>, decoder: &Arc<dyn VideoProducer>, start: ConsumerStart) {
    // The detached pump thread can invoke these delegates while the test scope is being torn down,
    // so they promote a weak reference to keep the harness alive for the duration of the call.
    let sink_delegates = Delegates {
        send_frame: {
            let weak = Arc::downgrade(harness);
            Box::new(move |lent_frame| {
                if let Some(harness) = weak.upgrade() {
                    harness.post(Message::LentFrame(lent_frame));
                }
            })
        },
        send_status: {
            let weak = Arc::downgrade(harness);
            Box::new(move |status, seek_id, checkpoint| {
                if let Some(harness) = weak.upgrade() {
                    harness.post(Message::Status(StatusMessage {
                        status,
                        seek_id,
                        checkpoint,
                    }));
                }
            })
        },
        notify_clock_resumed: Box::new(|| {}),
        transmit_seek: Box::new(|_| {}),
        transmit_time_reader: Box::new(|_| {}),
        transmit_ticking: Box::new(|_| {}),
    };
    assert!(
        harness
            .sink
            .set(RemoteVideoSink::create(sink_delegates).unwrap())
            .is_ok()
    );

    let consumer_delegates = remote_video_producer::Delegates {
        request_start: {
            let weak = Arc::downgrade(harness);
            Box::new(move || weak.upgrade().unwrap().sink().start_input())
        },
        request_suspend: {
            let weak = Arc::downgrade(harness);
            Box::new(move || {
                let harness = weak.upgrade().unwrap();
                if harness.holds_suspension_requests.load(Ordering::SeqCst) {
                    harness.has_held_suspension_request.store(true, Ordering::SeqCst);
                    return;
                }
                harness.sink().suspend_input();
            })
        },
        request_seek: {
            let weak = Arc::downgrade(harness);
            Box::new(move |timestamp, invalidate_held_data, newest_received_lend_id| {
                weak.upgrade()
                    .unwrap()
                    .sink()
                    .seek_upstream(timestamp, invalidate_held_data, newest_received_lend_id);
            })
        },
    };
    assert!(
        harness
            .consumer
            .set(RemoteVideoProducer::create(consumer_delegates))
            .is_ok()
    );
    let weak = Arc::downgrade(harness);
    harness.consumer().set_wake_handler(Some(Box::new(move || {
        if let Some(harness) = weak.upgrade() {
            harness.wake();
        }
    })));

    // harness.consumer is set before connect_input, whose lock publishes it to the pump before the
    // pump can send anything to the consumer.
    harness.sink().connect_input(decoder).unwrap();
    if start == ConsumerStart::Suspended {
        harness.consumer().suspend();
    } else {
        harness.consumer().start();
    }
}

// Without seeks the node must deliver every decoded frame, in order, exactly once: the count and
// timestamps are deterministic even though the pump and the drainer run concurrently.
#[test]
fn remote_video_node_delivers_every_frame_in_order() {
    let _installed_decoders = install_test_video_decoders();
    let reference = decode_reference_timestamps(TEST_CLIP);
    assert!(!reference.is_empty());

    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder: Arc<dyn VideoProducer> = make_decoder(&event_loop, TEST_CLIP);
    let harness = VideoEdgeTestHarness::create();
    wire_full_node(&harness, &decoder, ConsumerStart::Running);

    let mut delivered = Vec::new();
    let time_limit = TimeLimit::start();
    while !time_limit.has_passed() {
        event_loop.pump();
        harness.deliver_messages();
        let output = harness.consumer().peek();
        if output.status == PipelineStatus::HaveData {
            delivered.push(output.frame.unwrap().timestamp());
            harness.consumer().consume();
            continue;
        }
        if output.status == PipelineStatus::EndOfStream {
            break;
        }
    }

    assert_eq!(delivered, reference);
}

#[test]
fn remote_video_node_suspended_before_starting_delivers_nothing_until_a_seek() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder: Arc<dyn VideoProducer> = make_decoder(&event_loop, TEST_CLIP);
    let harness = VideoEdgeTestHarness::create();
    wire_full_node(&harness, &decoder, ConsumerStart::Suspended);

    let pump_until_consumer_reports = |status: PipelineStatus| {
        let time_limit = TimeLimit::start();
        while !time_limit.has_passed() {
            event_loop.pump();
            harness.deliver_messages();
            let reported_status = harness.consumer().peek().status;
            if reported_status == status {
                return true;
            }
            if reported_status == PipelineStatus::HaveData {
                return false;
            }
        }
        false
    };
    assert!(pump_until_consumer_reports(PipelineStatus::Suspended));

    harness.consumer().seek(Duration::zero(), InvalidateHeldData::No);
    assert!(pump_until_consumer_reports(PipelineStatus::HaveData));
}

// A producer that played to its end before its sink attached still reports that end. Until the consumer's suspension
// reaches the pump, the pump must not pass it on, or the consumer would see an end that the clock may be far from.
#[test]
fn remote_video_node_attached_suspended_to_an_ended_producer_reports_no_end_of_stream() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder = make_decoder(&event_loop, TEST_CLIP);
    decoder.start();
    assert!(event_loop.pump_until(
        || {
            let output = decoder.peek();
            if output.frame.is_some() {
                decoder.consume();
            }
            output.status == PipelineStatus::EndOfStream
        },
        TEST_TIME_LIMIT
    ));

    let input = FirstPeekRecordingVideoProducer::create(decoder);
    let harness = VideoEdgeTestHarness::create();
    harness.holds_suspension_requests.store(true, Ordering::SeqCst);
    let recorded_input: Arc<dyn VideoProducer> = input.clone();
    wire_full_node(&harness, &recorded_input, ConsumerStart::Suspended);
    assert!(harness.has_held_suspension_request.load(Ordering::SeqCst));

    let mut consumer_saw_end_of_stream = false;
    let mut pump_until_consumer_reports = |status: PipelineStatus| {
        event_loop.pump_until(
            || {
                harness.deliver_messages();
                let reported_status = harness.consumer().peek().status;
                if reported_status == PipelineStatus::EndOfStream {
                    consumer_saw_end_of_stream = true;
                }
                reported_status == status
            },
            TEST_TIME_LIMIT,
        )
    };

    // Give a pump that peeks too early the time to do so. Whether it does is checked from what it first saw.
    let time_limit = TimeLimit::start_with_limit(Duration::from_milliseconds(100));
    while !time_limit.has_passed() {
        event_loop.pump();
        harness.deliver_messages();
    }

    harness.sink().suspend_input();
    assert!(pump_until_consumer_reports(PipelineStatus::Suspended));
    let first_peeked_status = input.first_peeked_status();
    assert!(first_peeked_status.is_some());
    if let Some(first_peeked_status) = first_peeked_status {
        assert_eq!(first_peeked_status, PipelineStatus::Suspended);
    }

    harness.consumer().seek(Duration::zero(), InvalidateHeldData::No);
    assert!(pump_until_consumer_reports(PipelineStatus::HaveData));
    assert!(!consumer_saw_end_of_stream);
}

// Stress the boundary under genuine concurrency: the pump thread and the draining thread race while
// seeks are injected mid-drain. Seeks go backward, so a correct node visibly rewinds; a leaked
// superseded-generation frame comes from ahead of where we were and trips the assertion. Also catches
// crashes, deadlocks, and lend leaks (which would starve the pool and hang). Repeat the executable to
// widen the interleaving coverage.
#[test]
fn remote_video_node_streams_and_seeks_under_concurrency() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder: Arc<dyn VideoProducer> = make_decoder(&event_loop, TEST_CLIP);
    let harness = VideoEdgeTestHarness::create();
    wire_full_node(&harness, &decoder, ConsumerStart::Running);

    let stop = AtomicBool::new(false);
    let frames_pulled = AtomicUsize::new(0);
    let stale_detected = AtomicBool::new(false);
    let stale_observed_ms = AtomicI64::new(0);
    let stale_pre_seek_ms = AtomicI64::new(0);

    std::thread::scope(|scope| {
        let drainer = std::thread::Builder::new()
            .name("Consumer Drainer".into())
            .spawn_scoped(scope, || {
                let seek_step = Duration::from_milliseconds(300);
                let mut since_seek: usize = 0;
                let mut have_consumed = false;
                let mut last_consumed = Duration::zero();
                let mut just_seeked = false;
                let mut pre_seek_timestamp = Duration::zero();

                macro_rules! seek_to {
                    ($target:expr) => {{
                        pre_seek_timestamp = last_consumed;
                        harness.consumer().seek($target, InvalidateHeldData::No);
                        just_seeked = true;
                        since_seek = 0;
                    }};
                }

                while !stop.load(Ordering::Relaxed) {
                    harness.deliver_messages();

                    let output = harness.consumer().peek();
                    if output.status == PipelineStatus::HaveData {
                        assert!(output.frame.is_some());
                        let timestamp = output.frame.unwrap().timestamp();
                        if just_seeked {
                            if timestamp >= pre_seek_timestamp {
                                stale_observed_ms.store(timestamp.to_milliseconds(), Ordering::Relaxed);
                                stale_pre_seek_ms.store(pre_seek_timestamp.to_milliseconds(), Ordering::Relaxed);
                                stale_detected.store(true, Ordering::Relaxed);
                            }
                            just_seeked = false;
                        }

                        if have_consumed {
                            since_seek += 1;
                        }
                        if have_consumed && since_seek >= 20 {
                            // Seek with this frame still queued, so the drop covers it as well as the frames behind it.
                            if last_consumed > seek_step {
                                seek_to!(last_consumed - seek_step);
                            } else {
                                seek_to!(Duration::zero());
                            }
                            continue;
                        }

                        last_consumed = timestamp;
                        have_consumed = true;
                        frames_pulled.fetch_add(1, Ordering::Relaxed);
                        harness.consumer().consume();
                        continue;
                    }

                    // Loop the clip (also a backward seek) so the stream keeps running for the test window.
                    if output.status == PipelineStatus::EndOfStream && have_consumed {
                        seek_to!(Duration::zero());
                    }

                    let mut state = harness.mutex.lock().unwrap();
                    while !state.signaled && !stop.load(Ordering::Relaxed) && state.pending_messages.is_empty() {
                        state = harness.signal.wait(state).unwrap();
                    }
                    state.signaled = false;
                }
            })
            .unwrap();

        let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(1));
        while !time_limit.has_passed() {
            event_loop.pump();
        }

        stop.store(true, Ordering::Relaxed);
        harness.wake();
        drainer.join().unwrap();
    });

    assert!(
        !stale_detected.load(Ordering::Relaxed),
        "Stale frame at {}ms delivered after seeking back from {}ms",
        stale_observed_ms.load(Ordering::Relaxed),
        stale_pre_seek_ms.load(Ordering::Relaxed)
    );
    assert!(frames_pulled.load(Ordering::Relaxed) > 0);
}

// Seeks in both directions, many of them landing in frames that are still on their way to the consumer, which the sink
// has to lend again. Whichever way a seek is resolved, the first frame after it must hold the target or come just
// before it, and the frames after that must follow in order, or a frame was skipped or a stale one delivered.
#[test]
fn remote_video_node_resolves_seeks_into_frames_on_their_way() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let decoder: Arc<dyn VideoProducer> = make_decoder(&event_loop, TEST_CLIP);
    let harness = VideoEdgeTestHarness::create_with_delivery_delay(Duration::from_milliseconds(3));
    wire_full_node(&harness, &decoder, ConsumerStart::Running);

    let stop = AtomicBool::new(false);
    let seek_count = AtomicUsize::new(0);
    let failure_detected = AtomicBool::new(false);
    let failure_target_ms = AtomicI64::new(0);
    let failure_frame_ms = AtomicI64::new(0);

    std::thread::scope(|scope| {
        let drainer = std::thread::Builder::new()
            .name("Consumer Drainer".into())
            .spawn_scoped(scope, || {
                let mut random_state: u32 = 0x9e37_79b9;
                let mut next_random = |bound: u32| {
                    random_state ^= random_state << 13;
                    random_state ^= random_state >> 17;
                    random_state ^= random_state << 5;
                    random_state % bound
                };

                let mut seek_target: Option<Duration> = None;
                let mut last_timestamp: Option<Duration> = None;
                let mut frames_since_seek: usize = 0;
                let fail = |target: Duration, frame_timestamp: Duration| {
                    failure_target_ms.store(target.to_milliseconds(), Ordering::Relaxed);
                    failure_frame_ms.store(frame_timestamp.to_milliseconds(), Ordering::Relaxed);
                    failure_detected.store(true, Ordering::Relaxed);
                };

                macro_rules! seek_to {
                    ($target:expr) => {{
                        let target = $target;
                        harness.consumer().seek(target, InvalidateHeldData::No);
                        seek_target = Some(target);
                        last_timestamp = None;
                        frames_since_seek = 0;
                        seek_count.fetch_add(1, Ordering::Relaxed);
                    }};
                }

                while !stop.load(Ordering::Relaxed) {
                    harness.deliver_messages();

                    let output = harness.consumer().peek();
                    if output.status == PipelineStatus::HaveData {
                        let timestamp = output.frame.unwrap().timestamp();
                        if let Some(seek_target) = seek_target
                            && last_timestamp.is_none()
                            && timestamp > seek_target
                        {
                            fail(seek_target, timestamp);
                        }
                        if last_timestamp.is_some_and(|last_timestamp| timestamp <= last_timestamp) {
                            fail(seek_target.unwrap_or(Duration::zero()), timestamp);
                        }
                        last_timestamp = Some(timestamp);
                        harness.consumer().consume();

                        frames_since_seek += 1;
                        if frames_since_seek >= 4 + next_random(8) as usize {
                            // Mostly short hops forward, which land in the frames still on their way, and some jumps
                            // anywhere.
                            if next_random(4) != 0 {
                                seek_to!(timestamp + Duration::from_milliseconds(i64::from(10 + next_random(120))));
                            } else {
                                seek_to!(Duration::from_milliseconds(i64::from(next_random(4500))));
                            }
                        }
                        continue;
                    }
                    if output.status == PipelineStatus::EndOfStream {
                        seek_to!(Duration::from_milliseconds(i64::from(next_random(2000))));
                        continue;
                    }

                    let mut state = harness.mutex.lock().unwrap();
                    if state.pending_messages.is_empty() {
                        while !state.signaled && !stop.load(Ordering::Relaxed) && state.pending_messages.is_empty() {
                            state = harness.signal.wait(state).unwrap();
                        }
                    }
                    state.signaled = false;
                }
            })
            .unwrap();

        let time_limit = TimeLimit::start_with_limit(Duration::from_milliseconds(1500));
        while !time_limit.has_passed() {
            event_loop.pump();
        }

        stop.store(true, Ordering::Relaxed);
        harness.wake();
        drainer.join().unwrap();
    });

    assert!(
        !failure_detected.load(Ordering::Relaxed),
        "Frame at {}ms delivered out of place after seeking to {}ms",
        failure_frame_ms.load(Ordering::Relaxed),
        failure_target_ms.load(Ordering::Relaxed)
    );
    assert!(seek_count.load(Ordering::Relaxed) > 10);
}
