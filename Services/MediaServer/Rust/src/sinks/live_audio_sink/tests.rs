/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::sinks::audio_output_factory::test_support::*;
use crate::tests::*;
use libmedia_rust::media_time::MediaTimeProgression;
use std::sync::atomic::{AtomicUsize, Ordering};

// A live sink playing the producer's blocks on the clock, whose output is played by hand once it has data.
struct LiveSinkFixture {
    clock: AnchoredClock,
    outputs: Arc<FakeOutputs>,
    log: Arc<StatusLog>,
    sink: Arc<LiveAudioSink>,
}

impl LiveSinkFixture {
    fn new(
        event_loop: &Arc<ManuallyPumpedEventLoop>,
        clock_time: Duration,
        producer: &Arc<ScriptedAudioProducer>,
    ) -> Self {
        let clock = AnchoredClock::new(clock_time, MediaTimeProgression::Advancing);
        let outputs = FakeOutputs::create();
        let log = StatusLog::create();
        let sink = LiveAudioSink::try_create(
            event_loop.handle(),
            clock.reader(),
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
        sink.clock_resumed();
        // The sink takes what its input has as soon as it can, up to the blocks it holds.
        pump_for(event_loop, milliseconds(50));
        assert!(event_loop.pump_until(|| producer.all_blocks_taken(), TEST_TIME_LIMIT));
        Self {
            clock,
            outputs,
            log,
            sink,
        }
    }
}

// The output is given the audio that the clock says is due when it is heard, and silence where none has arrived.
#[test]
fn live_audio_sink_plays_what_the_clock_says_is_due() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(995),
        &ScriptedAudioProducer::create(&[(48_000, 480)], PipelineStatus::Pending),
    );

    // The clock is at 995ms, which is frame 47760, and the audio starts at 1s, which is frame 48000.
    let output = fixture.outputs.stream().render_heard_at(480, fixture.clock.anchor);
    assert_eq!(output.len(), 480 * FakeDeviceStream::CHANNEL_COUNT);
    assert_eq!(first_channel_at(&output, 0), 0.0);
    assert_eq!(first_channel_at(&output, 239), 0.0);
    assert_eq!(first_channel_at(&output, 240), 48_000.0);
    assert_eq!(first_channel_at(&output, 479), 48_239.0);
}

#[test]
fn live_audio_sink_skips_audio_that_is_already_late() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[(47_000, 480), (48_000, 480)], PipelineStatus::Pending),
    );

    let output = fixture.outputs.stream().render_heard_at(480, fixture.clock.anchor);
    assert_eq!(first_channel_at(&output, 0), 48_000.0);
}

// The input gives a pause in what it plays as blocks of silence, once it knows how long the pause was. By then they are
// all late, and many more than the sink holds.
#[test]
fn live_audio_sink_plays_what_follows_a_long_pause_from_its_start() {
    const BLOCK_LENGTH: usize = 2_048;
    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = ScriptedAudioProducer::create(&[(48_000, 480)], PipelineStatus::Pending);
    let fixture = LiveSinkFixture::new(&event_loop, milliseconds(1000), &producer);
    let stream = fixture.outputs.stream();
    let before_pause = stream.render_heard_at(480, fixture.clock.anchor);
    assert_eq!(first_channel_at(&before_pause, 0), 48_000.0);

    let end_of_pause = 48_000 + 480_000;
    let during_pause = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(9_990));
    assert_eq!(first_channel_at(&during_pause, 479), 0.0);

    producer.give_more_blocks(
        (48_480..end_of_pause)
            .step_by(BLOCK_LENGTH)
            .map(|first_frame| (first_frame, BLOCK_LENGTH.min((end_of_pause - first_frame) as usize)))
            .chain([(end_of_pause, 480)]),
    );
    let sink_has_queued_a_block = || !fixture.sink.output_thread_data.lock().blocks.is_empty();
    assert!(event_loop.pump_until(sink_has_queued_a_block, TEST_TIME_LIMIT));

    let after_pause = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(10_000));
    assert_eq!(first_channel_at(&after_pause, 0), 528_000.0);
    assert_eq!(first_channel_at(&after_pause, 479), 528_479.0);
}

// A buffer is filled in whole frames, and what the sink says it wrote leaves out the samples past the last of them.
#[test]
fn live_audio_sink_writes_only_whole_frames() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[(48_000, 480)], PipelineStatus::Pending),
    );

    let mut buffer = vec![-1.0; 480 * FakeDeviceStream::CHANNEL_COUNT + 1];
    let samples_written = fixture
        .sink
        .output_thread_data
        .fill_output_buffer(&mut buffer, fixture.clock.anchor);
    assert_eq!(samples_written, 480 * FakeDeviceStream::CHANNEL_COUNT);
    assert_eq!(first_channel_at(&buffer, 479), 48_479.0);
}

// The output and the clock run at slightly different rates. A small drift is made up a frame at a time, and a large
// one at once.
#[test]
fn live_audio_sink_follows_the_clock_when_the_output_drifts() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(
            &[(48_000, 1_600), (49_600, 1_600), (51_200, 1_600), (52_800, 1_600)],
            PipelineStatus::Pending,
        ),
    );
    let stream = fixture.outputs.stream();

    let first = stream.render_heard_at(480, fixture.clock.anchor);
    assert_eq!(first_channel_at(&first, 0), 48_000.0);

    // The second buffer is heard 2ms later than the first one's length says, so one frame is skipped.
    let second = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(12));
    assert_eq!(first_channel_at(&second, 0), 48_481.0);

    // A buffer heard far from where the output has got to starts at the clock.
    let third = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(100));
    assert_eq!(first_channel_at(&third, 0), 52_800.0);
}

#[test]
fn live_audio_sink_reports_its_end_once_its_audio_has_been_played() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[(48_000, 480)], PipelineStatus::EndOfStream),
    );
    let stream = fixture.outputs.stream();

    pump_for(&event_loop, milliseconds(50));
    assert!(!fixture.log.contains(PipelineStatus::EndOfStream));

    // The clock has already passed the audio by the time the output takes it, so the end follows once it has.
    let _ = stream.render_heard_at(480, fixture.clock.anchor);
    assert!(event_loop.pump_until(|| fixture.log.contains(PipelineStatus::EndOfStream), TEST_TIME_LIMIT));
}

// The end isn't reported while the last audio is still to be heard, as playback ending would cut it short. The audio
// has been heard once the clock has passed it.
#[test]
fn live_audio_sink_reports_its_end_only_once_its_last_audio_is_heard() {
    let event_loop = ManuallyPumpedEventLoop::create();
    // The audio runs from 11 s to 11.01 s on the timeline.
    let mut fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[(528_000, 480)], PipelineStatus::EndOfStream),
    );
    let stream = fixture.outputs.stream();

    // The clock reaches the audio ten seconds from now, when the output says it will play it, so the sink can't have
    // seen the clock pass it before the test holds the clock.
    let heard_at = MonotonicTime::now() + Duration::from_seconds(10);
    fixture
        .clock
        .writer
        .publish_monotonic_anchor(heard_at, milliseconds(11_000), 1.0, MediaTimeProgression::Advancing);
    assert_eq!(
        stream.render_heard_at(480, heard_at).len(),
        480 * FakeDeviceStream::CHANNEL_COUNT
    );

    // The clock is held where the audio is still being heard, so no amount of waiting ends playback. Each buffer the
    // output asks for has the sink look again.
    fixture.clock.writer.publish_monotonic_anchor(
        MonotonicTime::now(),
        milliseconds(11_005),
        1.0,
        MediaTimeProgression::Stopped,
    );
    let _ = stream.render_heard_at(480, MonotonicTime::now());
    pump_for(&event_loop, milliseconds(50));
    assert!(!fixture.log.contains(PipelineStatus::EndOfStream));

    fixture.clock.writer.publish_monotonic_anchor(
        MonotonicTime::now(),
        milliseconds(11_010),
        1.0,
        MediaTimeProgression::Stopped,
    );
    let _ = stream.render_heard_at(480, MonotonicTime::now());
    assert!(event_loop.pump_until(|| fixture.log.contains(PipelineStatus::EndOfStream), TEST_TIME_LIMIT));
}

#[test]
fn live_audio_sink_suspends_its_output_while_paused_and_reopens_a_lost_one() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[], PipelineStatus::Pending),
    );
    assert_eq!(fixture.outputs.stream_count(), 1);
    assert_eq!(fixture.outputs.stream().resume_count(), 1);

    fixture.sink.clock_paused();
    assert_eq!(fixture.outputs.stream().discard_count(), 1);
    fixture.sink.clock_resumed();
    assert_eq!(fixture.outputs.stream().resume_count(), 2);

    fixture.outputs.stream().lose_output();
    assert!(event_loop.pump_until(|| fixture.outputs.stream_count() == 2, TEST_TIME_LIMIT));
    assert!(event_loop.pump_until(|| fixture.outputs.stream().resume_count() == 1, TEST_TIME_LIMIT));
}

#[test]
fn live_audio_sink_reopens_an_output_whose_requests_succeeded_before_its_loss_was_reported() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture = LiveSinkFixture::new(
        &event_loop,
        milliseconds(1000),
        &ScriptedAudioProducer::create(&[], PipelineStatus::Pending),
    );
    assert_eq!(fixture.outputs.stream_count(), 1);

    // The output goes away while its data callback runs: the sink hears of its requests, then of the loss.
    let lost_stream = fixture.outputs.stream();
    lost_stream
        .holds_requests
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fixture.sink.clock_paused();
    fixture.sink.clock_resumed();
    lost_stream.answer_requests_as_lost();
    while event_loop.pump() > 0 {}
    assert_eq!(fixture.outputs.stream_count(), 1);
    lost_stream.lose_output();
    assert!(event_loop.pump_until(|| fixture.outputs.stream_count() == 2, TEST_TIME_LIMIT));
    assert!(event_loop.pump_until(|| fixture.outputs.stream().resume_count() == 1, TEST_TIME_LIMIT));
    assert!(fixture.outputs.stream().is_playing());
}

#[test]
fn live_audio_sink_can_be_started_again_after_its_output_failed_to_open() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = AnchoredClock::new(milliseconds(1000), MediaTimeProgression::Advancing);
    let outputs = FakeOutputs::create();
    let sink = LiveAudioSink::try_create(
        event_loop.handle(),
        clock.reader(),
        None,
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    let error_count = Arc::new(AtomicUsize::new(0));
    sink.set_on_audio_output_error(Some(Box::new({
        let error_count = error_count.clone();
        move |_| {
            error_count.fetch_add(1, Ordering::SeqCst);
        }
    })));

    outputs.fail_to_open.store(true, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 0);

    outputs.fail_to_open.store(false, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 1);
}

#[test]
fn live_audio_sink_drops_an_output_whose_format_its_input_refused() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = AnchoredClock::new(milliseconds(1000), MediaTimeProgression::Advancing);
    let outputs = FakeOutputs::create();
    let sink = LiveAudioSink::try_create(
        event_loop.handle(),
        clock.reader(),
        None,
        FakeOutputs::factory_for(outputs.clone(), event_loop.handle()),
    )
    .unwrap();
    let error_count = Arc::new(AtomicUsize::new(0));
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
    assert!(sink.debug_info().stream_sample_specification.is_none());
    sink.clock_resumed();
    assert!(!outputs.stream().is_playing());

    producer.refuses_sample_specifications.store(false, Ordering::SeqCst);
    sink.start();
    assert_eq!(error_count.load(Ordering::SeqCst), 1);
    assert_eq!(outputs.stream_count(), 2);
    assert!(sink.debug_info().stream_sample_specification.is_some());
}
