/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::*;
use std::sync::mpsc;

fn spin_until_with_default_timeout(event_loop: &ManuallyPumpedEventLoop, condition: impl FnMut() -> bool) -> bool {
    event_loop.pump_until(condition, Duration::from_seconds(2))
}

fn create_pooled_frame(timestamp: Duration) -> Arc<VideoFrame> {
    create_test_frame(timestamp, Duration::from_milliseconds(33))
}

// Records what a sink lends, from its pump thread.
#[derive(Default)]
struct LentFrameRecorder {
    lent_frames: Mutex<Vec<LentFrame>>,
    transmitted_ticking: Mutex<Vec<bool>>,
}

impl LentFrameRecorder {
    fn count(&self) -> usize {
        self.lent_frames.lock().unwrap().len()
    }

    fn lend_id_at(&self, index: usize) -> u64 {
        self.lent_frames.lock().unwrap()[index].lend_id
    }

    fn seek_id_at(&self, index: usize) -> u32 {
        self.lent_frames.lock().unwrap()[index].seek_id
    }

    fn timestamp_at(&self, index: usize) -> Duration {
        self.lent_frames.lock().unwrap()[index].metadata.timestamp
    }
}

fn make_recorded_sink(recorder: &Arc<LentFrameRecorder>) -> Arc<RemoteVideoSink> {
    let delegates = Delegates {
        send_frame: {
            let recorder = recorder.clone();
            Box::new(move |lent_frame| recorder.lent_frames.lock().unwrap().push(lent_frame))
        },
        send_status: Box::new(|_, _, _| {}),
        notify_clock_resumed: Box::new(|| {}),
        transmit_seek: Box::new(|_| {}),
        transmit_time_reader: Box::new(|_| {}),
        transmit_ticking: {
            let recorder = recorder.clone();
            Box::new(move |ticking| recorder.transmitted_ticking.lock().unwrap().push(ticking))
        },
    };
    let sink = RemoteVideoSink::create(delegates).unwrap();
    // The consumer these sinks stand in for ticks.
    sink.set_ticking(true);
    sink
}

// Holds the pump thread where it lends a frame, which is outside the sink's lock, until the test lets it go on.
struct HeldLend {
    reached: mpsc::Receiver<()>,
    resume: mpsc::Sender<()>,
}

impl HeldLend {
    fn wait_until_reached(&self) {
        self.reached.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    }

    fn resume(self) {
        self.resume.send(()).unwrap();
    }
}

fn make_recorded_sink_holding_lend(
    recorder: &Arc<LentFrameRecorder>,
    index_of_held_lend: usize,
) -> (Arc<RemoteVideoSink>, HeldLend) {
    let (reached_sender, reached) = mpsc::channel();
    let (resume, resume_receiver) = mpsc::channel();
    let resume_receiver = Mutex::new(resume_receiver);
    let delegates = Delegates {
        send_frame: {
            let recorder = recorder.clone();
            Box::new(move |lent_frame| {
                let index = {
                    let mut lent_frames = recorder.lent_frames.lock().unwrap();
                    lent_frames.push(lent_frame);
                    lent_frames.len() - 1
                };
                if index == index_of_held_lend {
                    reached_sender.send(()).unwrap();
                    let _ = resume_receiver.lock().unwrap().recv();
                }
            })
        },
        send_status: Box::new(|_, _, _| {}),
        notify_clock_resumed: Box::new(|| {}),
        transmit_seek: Box::new(|_| {}),
        transmit_time_reader: Box::new(|_| {}),
        transmit_ticking: Box::new(|_| {}),
    };
    let sink = RemoteVideoSink::create(delegates).unwrap();
    sink.set_ticking(true);
    (sink, HeldLend { reached, resume })
}

fn make_sink_with_inert_delegates() -> Arc<RemoteVideoSink> {
    make_recorded_sink(&Arc::new(LentFrameRecorder::default()))
}

fn as_input(producer: &Arc<ScriptedVideoProducer>) -> Arc<dyn VideoProducer> {
    producer.clone()
}

// The sink's input has moved past the frames on their way to the consumer when the consumer asks for a seek. If those
// frames hold the target, they are lent again under the seek's stamp instead of seeking the input back.
#[test]
fn sink_lends_frames_on_their_way_again_for_a_seek_into_them() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    for i in 0..4 {
        producer.append_frame(create_pooled_frame(Duration::from_milliseconds(i * 33)));
    }
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 4));

    // The consumer had received only the first frame.
    let newest_received_lend_id = recorder.lend_id_at(0);
    sink.seek_upstream(
        Duration::from_milliseconds(70),
        InvalidateHeldData::No,
        newest_received_lend_id,
    );
    assert_eq!(producer.seek_count(), 0);

    assert!(
        spin_until_with_default_timeout(&event_loop, || recorder.count() == 6),
        "The frames on their way were not lent again"
    );
    assert_eq!(recorder.seek_id_at(4), 1);
    assert_eq!(recorder.timestamp_at(4), Duration::from_milliseconds(66));
    assert_eq!(recorder.timestamp_at(5), Duration::from_milliseconds(99));
    assert!(recorder.lend_id_at(5) > recorder.lend_id_at(3));
}

// A seek outside the frames on their way to the consumer goes to the input, whether those frames end before the target
// or the consumer had received them all.
#[test]
fn sink_seeks_its_input_for_seeks_outside_the_frames_on_their_way() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    for i in 0..4 {
        producer.append_frame(create_pooled_frame(Duration::from_milliseconds(i * 33)));
    }
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 4));

    sink.seek_upstream(
        Duration::from_seconds(5),
        InvalidateHeldData::No,
        recorder.lend_id_at(0),
    );
    assert_eq!(producer.seek_count(), 1);

    sink.seek_upstream(
        Duration::from_milliseconds(70),
        InvalidateHeldData::No,
        recorder.lend_id_at(3),
    );
    assert_eq!(producer.seek_count(), 2);

    sink.seek_upstream(
        Duration::from_milliseconds(70),
        InvalidateHeldData::Yes,
        recorder.lend_id_at(0),
    );
    assert_eq!(producer.seek_count(), 3);
}

// A seek the consumer holds nothing for goes to the input right away, and the consumer's request for it, which
// follows, is already answered; a request for anywhere else is a new seek.
#[test]
fn sink_seeks_its_input_directly_when_the_consumer_holds_nothing_for_the_seek() {
    let sink = make_sink_with_inert_delegates();
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();

    sink.seek(Duration::from_seconds(1), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 1);
    sink.seek_upstream(Duration::from_seconds(1), InvalidateHeldData::No, 0);
    assert_eq!(producer.seek_count(), 1);

    sink.seek_upstream(Duration::from_seconds(2), InvalidateHeldData::No, 0);
    assert_eq!(producer.seek_count(), 2);
}

// A consumer that doesn't tick may leave its suspended input be for a seek, so the seek waits for its request. The sink
// passes the ticking on to the consumer.
#[test]
fn sink_leaves_seeks_to_a_consumer_that_does_not_tick() {
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);
    sink.set_ticking(false);
    assert_eq!(*recorder.transmitted_ticking.lock().unwrap(), [true, false]);
    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();

    sink.seek(Duration::from_seconds(1), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 0);
    sink.seek_upstream(Duration::from_seconds(1), InvalidateHeldData::No, 0);
    assert_eq!(producer.seek_count(), 1);
}

// The consumer may seek on its own while a direct seek awaits its request, as when it starts ticking again. Its
// request supersedes the direct seek, so the input follows the consumer, pumping resumes under the request's stamp,
// and the request for the direct seek, which arrives after, is a seek of its own again.
#[test]
fn a_request_for_another_seek_supersedes_the_direct_seek() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();

    sink.seek(Duration::from_seconds(1), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 1);

    producer.append_frame(create_pooled_frame(Duration::from_seconds(2)));
    sink.seek_upstream(Duration::from_seconds(2), InvalidateHeldData::No, 0);
    assert_eq!(producer.seek_count(), 2);
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 1));
    assert_eq!(recorder.seek_id_at(0), 1);

    sink.seek_upstream(
        Duration::from_seconds(1),
        InvalidateHeldData::No,
        recorder.lend_id_at(0),
    );
    assert_eq!(producer.seek_count(), 3);
}

// The frames lent across the edge may satisfy a seek on the consumer's side, so such a seek waits for the consumer's
// decision.
#[test]
fn sink_leaves_seeks_within_the_lent_frames_to_the_consumer() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    producer.append_frame(create_pooled_frame(Duration::zero()));
    producer.append_frame(create_pooled_frame(Duration::from_milliseconds(33)));
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 2));

    sink.seek(Duration::from_milliseconds(20), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 0);
    sink.seek_upstream(
        Duration::from_milliseconds(20),
        InvalidateHeldData::No,
        recorder.lend_id_at(1),
    );
    assert_eq!(producer.seek_count(), 1);

    sink.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 2);
}

// Between the direct seek and the consumer's request for it, a frame of the new position would be stamped with the
// seek before it, so pumping waits for the request.
#[test]
fn pump_holds_off_after_a_direct_seek_until_the_consumer_requests_it() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.seek(Duration::from_seconds(1), InvalidateHeldData::No);
    assert_eq!(producer.seek_count(), 1);
    sink.start_input();
    producer.append_frame(create_pooled_frame(Duration::zero()));
    producer.append_frame(create_pooled_frame(Duration::from_milliseconds(33)));
    producer.wake();

    let hold_off_time_limit = TimeLimit::start_with_limit(Duration::from_milliseconds(100));
    while !hold_off_time_limit.has_passed() {
        assert_eq!(recorder.count(), 0);
        event_loop.pump();
    }

    sink.seek_upstream(Duration::from_seconds(1), InvalidateHeldData::No, 0);
    assert_eq!(producer.seek_count(), 1);
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() > 0));
    assert_eq!(recorder.seek_id_at(0), 1);
}

// The pump stops taking frames from its input once the limit of frames lent at once is reached, until one comes back.
#[test]
fn pump_waits_for_a_release_once_it_has_lent_its_limit() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    let frame = create_pooled_frame(Duration::zero());
    for _ in 0..RemoteVideoSink::MAX_LENT_FRAME_COUNT + 1 {
        producer.append_frame(frame.clone());
    }
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();

    assert!(spin_until_with_default_timeout(&event_loop, || {
        recorder.count() == RemoteVideoSink::MAX_LENT_FRAME_COUNT
    }));
    let hold_off_time_limit = TimeLimit::start_with_limit(Duration::from_milliseconds(100));
    while !hold_off_time_limit.has_passed() {
        assert_eq!(recorder.count(), RemoteVideoSink::MAX_LENT_FRAME_COUNT);
        event_loop.pump();
    }

    sink.release_frame(recorder.lend_id_at(0));
    assert!(spin_until_with_default_timeout(&event_loop, || {
        recorder.count() == RemoteVideoSink::MAX_LENT_FRAME_COUNT + 1
    }));
}

// A stopped pump lends nothing more, but the frames it lent stay lent until the consumer releases them.
#[test]
fn stopped_pump_keeps_its_lent_frames_until_they_are_released() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let sink = make_recorded_sink(&recorder);

    let producer = ScriptedVideoProducer::create();
    producer.append_frame(create_pooled_frame(Duration::zero()));
    producer.append_frame(create_pooled_frame(Duration::from_milliseconds(33)));
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 2));

    sink.stop();
    assert!(sink.has_lent_frames());

    sink.release_frame(recorder.lend_id_at(0));
    assert!(sink.has_lent_frames());
    sink.release_frame(recorder.lend_id_at(1));
    assert!(!sink.has_lent_frames());
}

// A lent frame is consumed from the input it came from. An input that replaces that one before then keeps its frames.
#[test]
fn a_frame_lent_from_an_input_that_is_replaced_is_not_consumed_from_its_replacement() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let (sink, held_lend) = make_recorded_sink_holding_lend(&recorder, 0);

    let producer = ScriptedVideoProducer::create();
    producer.append_frame(create_pooled_frame(Duration::zero()));
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    held_lend.wait_until_reached();

    let replacement = ScriptedVideoProducer::create();
    replacement.append_frame(create_pooled_frame(Duration::from_seconds(1)));
    replacement.append_frame(create_pooled_frame(Duration::from_seconds(2)));
    sink.disconnect_input(&as_input(&producer));
    sink.connect_input(&as_input(&replacement)).unwrap();
    held_lend.resume();

    assert!(spin_until_with_default_timeout(&event_loop, || recorder.count() == 3));
    assert_eq!(recorder.timestamp_at(1), Duration::from_seconds(1));
    assert_eq!(recorder.timestamp_at(2), Duration::from_seconds(2));
}

type WhetherReleasedUnderTheLock = Arc<Mutex<Option<bool>>>;

// A frame that records, as its storage is released, whether the sink's lock was held.
fn create_frame_recording_its_release(
    sink: &RemoteVideoSink,
    timestamp: Duration,
) -> (Arc<VideoFrame>, WhetherReleasedUnderTheLock) {
    let released_under_the_lock = WhetherReleasedUnderTheLock::default();
    let on_release = {
        let thread_data = Arc::downgrade(&sink.thread_data);
        let released_under_the_lock = released_under_the_lock.clone();
        Box::new(move || {
            let lock_was_held = thread_data
                .upgrade()
                .is_some_and(|thread_data| thread_data.mutex.try_lock().is_err());
            *released_under_the_lock.lock().unwrap() = Some(lock_was_held);
        })
    };
    let frame = create_test_frame_with_release_callback(timestamp, Duration::from_milliseconds(33), Some(on_release));
    (frame, released_under_the_lock)
}

// Leaves the sink with a frame to lend again that nothing else refers to, and its pump thread held outside its lock.
fn hold_the_last_reference_to_a_frame_to_lend_again() -> (Arc<RemoteVideoSink>, HeldLend, WhetherReleasedUnderTheLock) {
    let recorder = Arc::new(LentFrameRecorder::default());
    let (sink, held_lend) = make_recorded_sink_holding_lend(&recorder, 3);

    let producer = ScriptedVideoProducer::create();
    producer.append_frame(create_pooled_frame(Duration::zero()));
    producer.append_frame(create_pooled_frame(Duration::from_milliseconds(33)));
    let (frame, released_under_the_lock) = create_frame_recording_its_release(&sink, Duration::from_milliseconds(66));
    producer.append_frame(frame);
    producer.append_frame(create_pooled_frame(Duration::from_milliseconds(99)));
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    held_lend.wait_until_reached();

    sink.seek_upstream(
        Duration::from_milliseconds(70),
        InvalidateHeldData::No,
        recorder.lend_id_at(0),
    );
    assert_eq!(producer.seek_count(), 0);
    sink.release_frame(recorder.lend_id_at(2));
    assert_eq!(*released_under_the_lock.lock().unwrap(), None);
    (sink, held_lend, released_under_the_lock)
}

// Releasing a frame's storage may call back into the sink, so the sink lets go of its frames with its lock released.
#[test]
fn a_seek_drops_the_frames_to_lend_again_outside_the_lock() {
    let (sink, held_lend, released_under_the_lock) = hold_the_last_reference_to_a_frame_to_lend_again();
    sink.seek_upstream(Duration::from_seconds(5), InvalidateHeldData::Yes, 0);
    assert_eq!(*released_under_the_lock.lock().unwrap(), Some(false));
    held_lend.resume();
}

#[test]
fn an_exiting_sink_drops_the_frames_to_lend_again_outside_the_lock() {
    let (sink, held_lend, released_under_the_lock) = hold_the_last_reference_to_a_frame_to_lend_again();
    drop(sink);
    assert_eq!(*released_under_the_lock.lock().unwrap(), Some(false));
    held_lend.resume();
}

#[test]
fn the_pump_drops_a_lent_frame_that_its_input_no_longer_holds_outside_the_lock() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let recorder = Arc::new(LentFrameRecorder::default());
    let (sink, held_lend) = make_recorded_sink_holding_lend(&recorder, 0);

    let producer = ScriptedVideoProducer::create();
    let (frame, released_under_the_lock) = create_frame_recording_its_release(&sink, Duration::zero());
    producer.append_frame(frame);
    sink.connect_input(&as_input(&producer)).unwrap();
    sink.start_input();
    held_lend.wait_until_reached();

    sink.release_frame(recorder.lend_id_at(0));
    sink.disconnect_input(&as_input(&producer));
    drop(producer);
    assert_eq!(*released_under_the_lock.lock().unwrap(), None);
    held_lend.resume();

    assert!(spin_until_with_default_timeout(&event_loop, || {
        released_under_the_lock.lock().unwrap().is_some()
    }));
    assert_eq!(*released_under_the_lock.lock().unwrap(), Some(false));
}

#[cfg(cpp_media_libraries)]
mod with_cpp_media_libraries;
