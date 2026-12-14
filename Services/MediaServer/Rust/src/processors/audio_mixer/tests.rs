/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
#[cfg(cpp_media_libraries)]
#[cfg(cpp_media_libraries)]
#[cfg(cpp_media_libraries)]
use crate::producers::decoded_audio_producer::{DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT, DecodedAudioProducer};
use crate::sinks::audio_output_factory::test_support::RecordingAudioProducer;
#[cfg(cpp_media_libraries)]
use crate::tests::streams::*;
use crate::tests::*;
use libaudio_rust::channel_map::ChannelMap;
#[cfg(cpp_media_libraries)]
use libmedia_rust::track_type::TrackType;
#[cfg(cpp_media_libraries)]
use std::sync::atomic::{AtomicBool, Ordering};

struct ScriptedAudioProducerState {
    specification: SampleSpecification,
    block: AudioBlock,
}

// An input that always has one block of silence to mix.
struct ScriptedAudioProducer {
    state: Mutex<ScriptedAudioProducerState>,
}

impl ScriptedAudioProducer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ScriptedAudioProducerState {
                specification: SampleSpecification::default(),
                block: AudioBlock::default(),
            }),
        })
    }
}

impl MediaPipelineNode for ScriptedAudioProducer {}

impl AudioProducer for ScriptedAudioProducer {
    fn start(&self) {}

    fn consume(&self) {
        self.state.lock().unwrap().block.clear();
    }

    fn set_wake_handler(&self, _: Option<PipelineWakeHandler>) {}

    fn seek(&self, _: Duration) {}

    fn set_output_sample_specification(&self, specification: SampleSpecification) -> ErrorOr<()> {
        self.state.lock().unwrap().specification = specification;
        Ok(())
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        if state.block.is_empty() {
            state.block.initialize_at_frame_index(state.specification, 0, 128);
            for channel in 0..usize::from(state.specification.channel_count()) {
                state.block.channel_data_mut(channel).fill(0.0);
            }
        }
        callback(AudioProducerOutput {
            block: Some(&state.block),
            status: PipelineStatus::HaveData,
            checkpoint: 0,
        });
    }
}

// An input with no data to mix, which reports whatever status and checkpoint the test gives it.
struct WaitingAudioProducer {
    state: Mutex<(PipelineStatus, PipelineCheckpoint)>,
}

impl WaitingAudioProducer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((PipelineStatus::Blocked, 0)),
        })
    }

    fn set_status(&self, status: PipelineStatus) {
        self.state.lock().unwrap().0 = status;
    }

    fn set_state(&self, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        *self.state.lock().unwrap() = (status, checkpoint);
    }
}

impl MediaPipelineNode for WaitingAudioProducer {}

impl AudioProducer for WaitingAudioProducer {
    fn start(&self) {}

    fn consume(&self) {}

    fn set_wake_handler(&self, _: Option<PipelineWakeHandler>) {}

    fn seek(&self, _: Duration) {}

    fn set_output_sample_specification(&self, _: SampleSpecification) -> ErrorOr<()> {
        Ok(())
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        let (status, checkpoint) = *self.state.lock().unwrap();
        callback(AudioProducerOutput {
            block: None,
            status,
            checkpoint,
        });
    }
}

struct PeekedOutput {
    has_block: bool,
    status: PipelineStatus,
    checkpoint: PipelineCheckpoint,
}

fn peek(mixer: &AudioMixer) -> PeekedOutput {
    let mut peeked = None;
    mixer.peek(&mut |output| {
        peeked = Some(PeekedOutput {
            has_block: output.block.is_some(),
            status: output.status,
            checkpoint: output.checkpoint,
        });
    });
    peeked.unwrap()
}

// A seek to a timestamp whose frame index saturates must not overflow the mixer's frame window arithmetic.
#[test]
fn seek_to_unrepresentable_timestamp_ends_the_stream() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mixer = AudioMixer::create(event_loop.handle());
    let input: Arc<dyn AudioProducer> = ScriptedAudioProducer::new();
    mixer.connect_input(&input).unwrap();
    mixer
        .set_output_sample_specification(SampleSpecification::new(48_000, ChannelMap::stereo()))
        .unwrap();

    mixer.seek(Duration::max());
    mixer.start();

    let output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::EndOfStream);
    assert!(!output.has_block);
}

// A mix stops at the first input that has nothing to mix, but the mixer still reports the status of every input, so
// that it is blocked while any of them is.
#[test]
fn the_status_of_every_input_is_combined() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mixer = AudioMixer::create(event_loop.handle());
    let first_input = WaitingAudioProducer::new();
    let second_input = WaitingAudioProducer::new();
    mixer
        .connect_input(&(first_input.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer
        .connect_input(&(second_input.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer
        .set_output_sample_specification(SampleSpecification::new(48_000, ChannelMap::stereo()))
        .unwrap();
    mixer.seek(Duration::zero());
    mixer.start();

    assert_eq!(peek(&mixer).status, PipelineStatus::Blocked);

    first_input.set_status(PipelineStatus::Pending);
    assert_eq!(peek(&mixer).status, PipelineStatus::Blocked);

    first_input.set_status(PipelineStatus::Blocked);
    second_input.set_status(PipelineStatus::Pending);
    assert_eq!(peek(&mixer).status, PipelineStatus::Blocked);

    first_input.set_status(PipelineStatus::Pending);
    assert_eq!(peek(&mixer).status, PipelineStatus::Pending);
}

// A mix only reflects a change once every input has been observed after it, so the mixer passes on the oldest
// checkpoint among its inputs, each taken with that input's status.
#[test]
fn the_oldest_checkpoint_among_the_inputs_is_passed_on() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mixer = AudioMixer::create(event_loop.handle());
    let first_input = WaitingAudioProducer::new();
    let second_input = WaitingAudioProducer::new();
    mixer
        .connect_input(&(first_input.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer
        .connect_input(&(second_input.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer
        .set_output_sample_specification(SampleSpecification::new(48_000, ChannelMap::stereo()))
        .unwrap();
    mixer.seek(Duration::zero());
    mixer.start();

    let mut output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Blocked);
    assert_eq!(output.checkpoint, 0);

    // The first input has been given checkpoint 1 and continues, but the second has not been given it yet.
    first_input.set_state(PipelineStatus::Pending, 1);
    output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Blocked);
    assert_eq!(output.checkpoint, 0);

    second_input.set_state(PipelineStatus::Blocked, 1);
    output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Blocked);
    assert_eq!(output.checkpoint, 1);

    first_input.set_state(PipelineStatus::Blocked, 2);
    second_input.set_state(PipelineStatus::Pending, 2);
    output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Blocked);
    assert_eq!(output.checkpoint, 2);

    first_input.set_state(PipelineStatus::Pending, 3);
    second_input.set_state(PipelineStatus::Pending, 3);
    output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Pending);
    assert_eq!(output.checkpoint, 3);
}

fn peek_first_frame_index_and_sample_rate(mixer: &AudioMixer) -> Option<(i64, u32)> {
    let mut peeked = None;
    mixer.peek(&mut |output| {
        peeked = output
            .block
            .map(|block| (block.first_frame_index(), block.sample_specification().sample_rate()));
    });
    peeked
}

// The mixer stays at the same time when its sample rate changes, and it holds nothing that was mixed at the old rate.
#[test]
fn a_change_of_sample_rate_keeps_the_mix_head_at_the_same_time() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mixer = AudioMixer::create(event_loop.handle());
    let producer = RecordingAudioProducer::create();
    mixer
        .connect_input(&(producer.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer
        .set_output_sample_specification(SampleSpecification::new(44_100, ChannelMap::stereo()))
        .unwrap();
    mixer.seek(Duration::from_seconds(10));
    mixer.start();
    assert_eq!(peek_first_frame_index_and_sample_rate(&mixer), Some((441_000, 44_100)));

    mixer
        .set_output_sample_specification(SampleSpecification::new(48_000, ChannelMap::stereo()))
        .unwrap();
    assert_eq!(producer.seeks().last().unwrap().timestamp, Duration::from_seconds(10));
    assert_eq!(peek_first_frame_index_and_sample_rate(&mixer), Some((480_000, 48_000)));
}

#[cfg(cpp_media_libraries)]
pub(crate) fn seek_to_resume_and_pump_until_data(
    event_loop: &ManuallyPumpedEventLoop,
    node: &dyn AudioProducer,
    timestamp: Duration,
) -> bool {
    node.seek(timestamp);
    event_loop.pump_until(
        || {
            let mut status = PipelineStatus::Pending;
            node.peek(&mut |output| status = output.status);
            if status == PipelineStatus::Suspended {
                node.seek(timestamp);
                return false;
            }
            status == PipelineStatus::HaveData
        },
        TEST_TIME_LIMIT,
    )
}

#[cfg(cpp_media_libraries)]
#[test]
fn audio_mixer_seek_during_playback_rewakes_consumer() {
    let _installed_decoders = install_audio_decoders_for_test();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_5_1_underspecified.wav");
    let demuxer = create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();

    let mixer = AudioMixer::create(event_loop.handle());
    mixer
        .set_output_sample_specification(tracks[0].audio_data().sample_specification)
        .unwrap();
    mixer.connect_input(&(producer as Arc<dyn AudioProducer>)).unwrap();

    let consumer_woken = Arc::new(AtomicBool::new(false));
    let woken = consumer_woken.clone();
    mixer.set_wake_handler(Some(Box::new(move || woken.store(true, Ordering::SeqCst))));

    mixer.start();

    // Play until the mixer is producing data, mirroring steady playback (its wake-forwarding state is
    // now latched as it would be then).
    assert!(event_loop.pump_until(|| peek(&mixer).status == PipelineStatus::HaveData, TEST_TIME_LIMIT));
    mixer.consume();

    // Seek mid-playback. The consumer is now waiting to be woken (it is not polling anymore), so the
    // mixer must forward the producer's post-seek wake downstream or the seek never resolves.
    consumer_woken.store(false, Ordering::SeqCst);
    mixer.seek(Duration::zero());

    assert!(event_loop.pump_until(|| consumer_woken.load(Ordering::SeqCst), TEST_TIME_LIMIT));
}

#[cfg(cpp_media_libraries)]
#[test]
fn audio_mixer_forwards_a_suspended_input() {
    let _installed_decoders = install_audio_decoders_for_test();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedAudioProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();

    let mixer = AudioMixer::create(event_loop.handle());
    mixer
        .set_output_sample_specification(tracks[0].audio_data().sample_specification)
        .unwrap();
    mixer
        .connect_input(&(producer.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    mixer.start();

    // Leave the output unconsumed, so that the suspension arrives while data is buffered.
    assert!(seek_to_resume_and_pump_until_data(
        &event_loop,
        &*mixer,
        Duration::zero()
    ));

    assert!(event_loop.pump_until(
        || {
            sleep_past_the_idle_timeout();
            let mut status = PipelineStatus::Pending;
            producer.peek(&mut |output| status = output.status);
            status == PipelineStatus::Suspended
        },
        TEST_TIME_LIMIT
    ));

    // The mixer drops what it holds and reports the suspension, leaving the resume to its consumer's seek.
    let output = peek(&mixer);
    assert_eq!(output.status, PipelineStatus::Suspended);
    assert!(!output.has_block);

    assert!(seek_to_resume_and_pump_until_data(
        &event_loop,
        &*mixer,
        Duration::zero()
    ));
}
