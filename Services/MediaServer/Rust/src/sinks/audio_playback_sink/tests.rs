/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::sinks::audio_output_factory::test_support::*;
use crate::tests::*;

#[test]
fn audio_playback_sink_reseeks_its_input_from_the_written_output_without_moving_the_clock() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        AudioOutputFactory::create_null(),
    )
    .unwrap();
    let producer = RecordingAudioProducer::create();
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.start();
    assert!(
        event_loop.pump_until(|| !producer.seeks().is_empty(), TEST_TIME_LIMIT),
        "The sink never seeked its input"
    );

    sink.resume();
    let time_reader = sink.time_reader();
    assert!(event_loop.pump_until(
        || time_reader.current_time() > Duration::from_milliseconds(300),
        TEST_TIME_LIMIT
    ));

    let time_before_reseeking = time_reader.current_time();
    sink.reseek_input();
    let time_after_reseeking = time_reader.current_time();

    // The input continues the written output, at the media time that the written blocks reached by that frame.
    let seeks = producer.seeks();
    let reseek = seeks.last().unwrap();
    assert!(reseek.output_frame.is_some());
    assert!(reseek.output_frame.unwrap() > 0);
    let sample_rate = producer.output_sample_rate();
    let expected_timestamp = Duration::from_time_units(reseek.output_frame.unwrap() * 2, 1, sample_rate);
    assert!(reseek.timestamp > expected_timestamp - Duration::from_milliseconds(1));
    assert!(reseek.timestamp < expected_timestamp + Duration::from_milliseconds(1));

    assert!(time_after_reseeking >= time_before_reseeking);
    assert!(time_after_reseeking - time_before_reseeking < Duration::from_milliseconds(50));
    assert!(event_loop.pump_until(
        || time_reader.current_time() > time_after_reseeking + Duration::from_milliseconds(200),
        TEST_TIME_LIMIT
    ));
}

// Video sinks stop watching a stopped clock until they are told it resumed, so a seek while playing must hold the clock
// rather than stop it. Pausing must then stop it, even before the stream has finished stopping for the seek.
#[test]
fn audio_playback_sink_holds_its_clock_through_a_seek_while_playing() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        AudioOutputFactory::create_null(),
    )
    .unwrap();
    let producer = RecordingAudioProducer::create();
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.start();
    assert!(event_loop.pump_until(|| !producer.seeks().is_empty(), TEST_TIME_LIMIT));

    sink.resume();
    let time_reader = sink.time_reader();
    assert!(event_loop.pump_until(
        || time_reader.current_time() > Duration::from_milliseconds(100),
        TEST_TIME_LIMIT
    ));

    sink.seek(Duration::from_seconds(2));
    assert!(time_reader.time_state(MonotonicTime::now()).is_advancing);
    assert!(event_loop.pump_until(
        || time_reader.current_time() > Duration::from_milliseconds(2100),
        TEST_TIME_LIMIT
    ));

    sink.seek(Duration::from_seconds(1));
    sink.pause();
    assert!(!time_reader.time_state(MonotonicTime::now()).is_advancing);
    event_loop.pump();
    assert!(event_loop.pump_until(
        || !time_reader.time_state(MonotonicTime::now()).is_advancing,
        TEST_TIME_LIMIT
    ));
}

#[test]
fn audio_playback_sink_reports_readiness_at_zero_rate() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let last_status: Arc<Mutex<Option<PipelineStatus>>> = Arc::new(Mutex::new(None));
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new({
            let last_status = last_status.clone();
            move |status, _| *last_status.lock().unwrap() = Some(status)
        })),
        AudioOutputFactory::create_null(),
    )
    .unwrap();
    let input: Arc<dyn AudioProducer> = RecordingAudioProducer::create();
    sink.connect_input(&input).unwrap();
    sink.set_playback_rate(0.0);
    sink.start();
    sink.resume();

    // Readiness must resolve while playback is stopped, without waiting for a producer's idle timeout.
    assert!(
        event_loop.pump_until(
            || *last_status.lock().unwrap() == Some(PipelineStatus::HaveData),
            TEST_TIME_LIMIT
        ),
        "The sink did not report ready data at a playback rate of zero"
    );
    let time_reader = sink.time_reader();
    assert_eq!(time_reader.current_time(), Duration::zero());
    assert!(!time_reader.time_state(MonotonicTime::now()).is_advancing);

    // Seeking must also resolve while the clock remains stopped at the new position.
    *last_status.lock().unwrap() = None;
    let seek_target = Duration::from_seconds(2);
    sink.seek(seek_target);
    assert!(
        event_loop.pump_until(
            || *last_status.lock().unwrap() == Some(PipelineStatus::HaveData),
            TEST_TIME_LIMIT
        ),
        "The sink did not report ready data after seeking at a playback rate of zero"
    );
    assert_eq!(time_reader.current_time(), seek_target);
    assert!(!time_reader.time_state(MonotonicTime::now()).is_advancing);

    sink.set_playback_rate(1.0);
    assert!(event_loop.pump_until(
        || time_reader.current_time() > seek_target + Duration::from_milliseconds(100),
        TEST_TIME_LIMIT
    ));
}

// A sink whose playback rate is zero does not pull from its input, but nothing else reports its input's status, so it
// must still report that status as it changes.
#[test]
fn audio_playback_sink_reports_its_inputs_status_while_its_playback_rate_is_zero() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let last_dispatched_status: Arc<Mutex<Option<PipelineStatus>>> = Arc::new(Mutex::new(None));
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new({
            let last_dispatched_status = last_dispatched_status.clone();
            move |status, _| *last_dispatched_status.lock().unwrap() = Some(status)
        })),
        AudioOutputFactory::create_null(),
    )
    .unwrap();
    let producer = StatusAudioProducer::create(PipelineStatus::Blocked);
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.start();
    assert!(event_loop.pump_until(
        || *last_dispatched_status.lock().unwrap() == Some(PipelineStatus::Blocked),
        TEST_TIME_LIMIT
    ));

    sink.set_playback_rate(0.0);
    producer.set_status(PipelineStatus::Pending);
    assert!(event_loop.pump_until(
        || *last_dispatched_status.lock().unwrap() == Some(PipelineStatus::Pending),
        TEST_TIME_LIMIT
    ));
}

// A sink that plays the producer's blocks and drives the clock, whose output is played by hand once it has data.
struct PlaybackSinkFixture {
    outputs: Arc<FakeOutputs>,
    log: Arc<StatusLog>,
    sink: Arc<AudioPlaybackSink>,
}

impl PlaybackSinkFixture {
    fn new(event_loop: &Arc<ManuallyPumpedEventLoop>, producer: &Arc<ScriptedAudioProducer>) -> Self {
        let outputs = FakeOutputs::create();
        let log = StatusLog::create();
        let sink = AudioPlaybackSink::try_create(
            event_loop.handle(),
            Some(Box::new({
                let log = log.clone();
                move |status, _| log.statuses.lock().unwrap().push(status)
            })),
            FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
        )
        .unwrap();
        let input: Arc<dyn AudioProducer> = producer.clone();
        sink.connect_input(&input).unwrap();
        sink.start();
        sink.resume();
        // The sink takes what its input has as soon as it can, and the stream it resumes says so on the main thread.
        pump_for(event_loop, milliseconds(50));
        assert!(event_loop.pump_until(|| producer.all_blocks_taken(), TEST_TIME_LIMIT));
        Self { outputs, log, sink }
    }
}

// The clock is where the audio the output was last given is when the output says it is heard.
#[test]
fn audio_playback_sink_drives_the_clock_by_when_its_audio_is_heard() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = PlaybackSinkFixture::new(
        &event_loop,
        &ScriptedAudioProducer::create(&[(0, 1_600), (1_600, 1_600)], PipelineStatus::Pending),
    );

    let heard_at = MonotonicTime::now() + milliseconds(50);
    let output = fixture.outputs.stream().render_heard_at(480, heard_at);
    assert_eq!(output.len(), 480 * FakeDeviceStream::CHANNEL_COUNT);
    assert_eq!(first_channel_at(&output, 0), 0.0);
    assert_eq!(first_channel_at(&output, 479), 479.0);

    let time_state = fixture.sink.time_reader().time_state(heard_at + milliseconds(5));
    assert!(time_state.is_advancing);
    assert!(time_state.time >= Duration::from_microseconds(4_900));
    assert!(time_state.time <= Duration::from_microseconds(5_100));
}

// Pausing stops the stream at once, rather than letting it play out what it holds.
#[test]
fn audio_playback_sink_discards_its_output_when_paused() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = PlaybackSinkFixture::new(
        &event_loop,
        &ScriptedAudioProducer::create(&[(0, 1_600)], PipelineStatus::Pending),
    );
    let _ = fixture.outputs.stream().render_heard_at(480, MonotonicTime::now());

    fixture.sink.pause();
    assert_eq!(fixture.outputs.stream().discard_count(), 1);
    assert_eq!(fixture.outputs.stream().drain_count(), 0);
}

#[test]
fn audio_playback_sink_reopens_a_lost_output_and_plays_on() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = PlaybackSinkFixture::new(
        &event_loop,
        &ScriptedAudioProducer::create(&[(0, 1_600)], PipelineStatus::Pending),
    );
    assert_eq!(fixture.outputs.stream_count(), 1);

    let lost_stream = fixture.outputs.stream();
    lost_stream.lose_output();
    // Only the test and the outputs still hold the lost stream.
    assert_eq!(Arc::strong_count(&lost_stream), 2);

    // The sink's new stream plays in place of the lost one.
    assert!(event_loop.pump_until(|| fixture.outputs.stream_count() == 2, TEST_TIME_LIMIT));
    assert!(event_loop.pump_until(|| fixture.outputs.stream().resume_count() == 1, TEST_TIME_LIMIT));
    assert!(!Arc::ptr_eq(&fixture.outputs.stream(), &lost_stream));
    assert!(fixture.outputs.stream().is_playing());
}

#[test]
fn audio_playback_sink_reopens_its_output_after_loss_with_a_seek_in_flight() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    sink.start();
    sink.resume();
    assert!(event_loop.pump_until(
        || outputs.stream_count() == 1 && outputs.stream().is_playing(),
        TEST_TIME_LIMIT
    ));

    // The output goes away with the seek's request unanswered: the sink hears of the loss, then of the request's fate.
    let lost_stream = outputs.stream();
    lost_stream.holds_requests.store(true, Ordering::SeqCst);
    sink.seek(Duration::from_seconds(1));
    lost_stream.lose_output();
    assert!(event_loop.pump_until(|| outputs.stream_count() == 2, TEST_TIME_LIMIT));

    // The new stream seeks to the pending target and plays on.
    assert!(event_loop.pump_until(|| outputs.stream().is_playing(), TEST_TIME_LIMIT));
    let time_reader = sink.time_reader();
    assert!(event_loop.pump_until(
        || time_reader.current_time() >= Duration::from_seconds(1),
        TEST_TIME_LIMIT
    ));
}

#[test]
fn audio_playback_sink_reopens_an_output_whose_requests_succeeded_before_its_loss_was_reported() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    sink.start();
    sink.resume();
    assert!(event_loop.pump_until(
        || outputs.stream_count() == 1 && outputs.stream().is_playing(),
        TEST_TIME_LIMIT
    ));

    // The output goes away while its data callback runs: the sink hears of the seek's request, then of the loss.
    let lost_stream = outputs.stream();
    lost_stream.holds_requests.store(true, Ordering::SeqCst);
    sink.seek(Duration::from_seconds(1));
    lost_stream.answer_requests_as_lost();
    while event_loop.pump() > 0 {}
    assert_eq!(outputs.stream_count(), 1);
    lost_stream.lose_output();
    assert!(event_loop.pump_until(|| outputs.stream_count() == 2, TEST_TIME_LIMIT));

    // The new stream seeks to where the sink was and plays on.
    assert!(event_loop.pump_until(|| outputs.stream().is_playing(), TEST_TIME_LIMIT));
    let time_reader = sink.time_reader();
    assert!(event_loop.pump_until(
        || time_reader.current_time() >= Duration::from_seconds(1),
        TEST_TIME_LIMIT
    ));
}

// A stream goes on asking for audio until it has stopped for a seek, and then discards what it was given.
#[test]
fn audio_playback_sink_plays_the_first_audio_of_a_seek_target_once_its_stream_has_stopped_for_the_seek() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    // The sink holds the first four blocks, so it takes the last two only once the seek has let go of those.
    let producer = ScriptedAudioProducer::create(
        &[
            (0, 480),
            (480, 480),
            (960, 480),
            (1_440, 480),
            (48_000, 480),
            (48_480, 480),
        ],
        PipelineStatus::Pending,
    );
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.start();
    sink.resume();
    assert!(event_loop.pump_until(
        || outputs.stream().is_playing() && producer.taken_block_count() == OUTPUT_BLOCK_QUEUE_CAPACITY,
        TEST_TIME_LIMIT
    ));

    let stream = outputs.stream();
    stream.holds_requests.store(true, Ordering::SeqCst);
    sink.seek(Duration::from_seconds(1));
    assert!(event_loop.pump_until(|| producer.all_blocks_taken(), TEST_TIME_LIMIT));
    pump_for(&event_loop, milliseconds(50));
    let _ = stream.render_what_is_written(480);

    stream.holds_requests.store(false, Ordering::SeqCst);
    stream.answer_held_requests();
    assert!(event_loop.pump_until(|| stream.is_playing(), TEST_TIME_LIMIT));
    let output = stream.render_heard_at(480, MonotonicTime::now());
    assert_eq!(output.len(), 480 * FakeDeviceStream::CHANNEL_COUNT);
    assert_eq!(first_channel_at(&output, 0), 48_000.0);
}

#[test]
fn audio_playback_sink_can_be_started_again_after_its_input_refused_the_format_of_its_output() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    let error_count = Arc::new(AtomicU32::new(0));
    sink.set_on_audio_output_error(Some(Box::new({
        let error_count = error_count.clone();
        move |_| {
            error_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    let producer = RecordingAudioProducer::create();
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();

    producer.refuses_sample_specifications.store(true, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 1);

    producer.refuses_sample_specifications.store(false, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 2);
    sink.resume();
    assert!(event_loop.pump_until(|| outputs.stream().is_playing(), TEST_TIME_LIMIT));
}

#[test]
fn audio_playback_sink_does_not_give_a_refused_format_to_its_next_input() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    sink.set_on_audio_output_error(Some(Box::new(|_| {})));
    let refusing_producer = RecordingAudioProducer::create();
    refusing_producer
        .refuses_sample_specifications
        .store(true, Ordering::SeqCst);
    let refusing_input: Arc<dyn AudioProducer> = refusing_producer;
    sink.connect_input(&refusing_input).unwrap();
    sink.start();
    assert_eq!(outputs.stream_count(), 1);
    sink.disconnect_input(&refusing_input);

    let producer = RecordingAudioProducer::create();
    let input: Arc<dyn AudioProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    assert_eq!(producer.output_sample_rate(), 0);
    assert!(producer.seeks().is_empty());
}

#[test]
fn audio_playback_sink_can_be_started_again_after_its_output_failed_to_open() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let outputs = FakeOutputs::create();
    let sink = AudioPlaybackSink::try_create(
        event_loop.handle(),
        Some(Box::new(|_, _| {})),
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    let error_count = Arc::new(AtomicU32::new(0));
    sink.set_on_audio_output_error(Some(Box::new({
        let error_count = error_count.clone();
        move |_| {
            error_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    let input: Arc<dyn AudioProducer> = RecordingAudioProducer::create();
    sink.connect_input(&input).unwrap();

    outputs.fail_to_open.store(true, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 0);

    outputs.fail_to_open.store(false, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 1);
    sink.resume();
    assert!(event_loop.pump_until(|| outputs.stream().is_playing(), TEST_TIME_LIMIT));
}

// Once what the sink was given has been played and its input has nothing more, it says that it is waiting.
#[test]
fn audio_playback_sink_reports_waiting_once_it_runs_dry() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = PlaybackSinkFixture::new(
        &event_loop,
        &ScriptedAudioProducer::create(&[(0, 480)], PipelineStatus::Pending),
    );
    fixture.log.statuses.lock().unwrap().clear();

    let now = MonotonicTime::now();
    let _ = fixture.outputs.stream().render_heard_at(480, now);
    let _ = fixture.outputs.stream().render_heard_at(480, now + milliseconds(10));
    assert!(event_loop.pump_until(|| fixture.log.contains(PipelineStatus::Pending), TEST_TIME_LIMIT));
}
