/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use crate::audio_encoder::AudioEncoder;
use crate::decoders::ffi::FFmpegAudioConverter;
use crate::ipc_types::live_audio_feed_reader::{self, messages::AddSamples};
use crate::ipc_types::live_audio_feed_writer::{self, messages::SamplesTaken};
use crate::live_demuxer::LiveDemuxer;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::wire::Misbehavior;
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};
use libmedia_rust::audio_block::AudioBlock;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

type FeedConnection = Connection<live_audio_feed_reader::Endpoint, live_audio_feed_writer::Endpoint>;
type FeedDispatcher = DispatcherSlot<live_audio_feed_reader::Endpoint, live_audio_feed_writer::Endpoint>;

pub(crate) struct AudioPlayback(Arc<LiveDemuxer>);

struct Output {
    format: SampleSpecification,
    converter: FFmpegAudioConverter,
    playbacks: Vec<Weak<AudioPlayback>>,
}

impl Output {
    fn has_playbacks(&mut self) -> bool {
        self.playbacks.retain(|playback| playback.strong_count() != 0);
        !self.playbacks.is_empty()
    }

    fn play(&mut self, input: &AudioBlock, captured_at: MonotonicTime) {
        if self.converter.push_block(input).is_err() {
            return;
        }
        let mut block = AudioBlock::default();
        while self.converter.retrieve_block(&mut block).is_ok() {
            let mut samples = vec![0.0; block.sample_count()];
            block.copy_to_interleaved(&mut samples, 0);
            let samples: Arc<[f32]> = samples.into();
            let start = captured_at + (block.media_time_start() - input.media_time_start());
            for playback in self.playbacks.iter().filter_map(Weak::upgrade) {
                playback.0.push_audio_samples(samples.clone(), start);
            }
        }
    }
}

pub(crate) struct LiveAudioSource {
    feed: Arc<FeedConnection>,
    feed_dispatcher: FeedDispatcher,
    outputs: RefCell<Vec<Output>>,
    encoders: RefCell<Vec<Weak<AudioEncoder>>>,
}

impl LiveAudioSource {
    pub(crate) fn create(
        event_loop: EventLoopHandle,
        samples: ChannelEnd<{ live_audio_feed_reader::ENDPOINT_MAGIC }>,
    ) -> Option<Rc<Self>> {
        let transport = match samples.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("MediaServer: Unable to connect to a live audio feed: {}", error);
                return None;
            }
        };
        Some(Rc::new_cyclic(|source| {
            let source = LoopBoundWeak::<Self>::new(event_loop, source.clone());
            let (feed, feed_dispatcher) = FeedDispatcher::connect(transport, move || {
                source.post(|source| {
                    let mut handler = source.clone();
                    source.feed_dispatcher.dispatch_arrived(&mut handler);
                });
            });
            Self {
                feed,
                feed_dispatcher,
                outputs: RefCell::default(),
                encoders: RefCell::default(),
            }
        }))
    }

    pub(crate) fn add_playback(&self, demuxer: Arc<LiveDemuxer>) -> Option<Rc<AudioPlayback>> {
        let mut outputs = self.outputs.borrow_mut();
        outputs.retain_mut(Output::has_playbacks);
        let format = demuxer.audio_data().sample_specification;
        let playback = Rc::new(AudioPlayback(demuxer));
        if let Some(output) = outputs.iter_mut().find(|output| output.format == format) {
            output.playbacks.push(Rc::downgrade(&playback));
        } else {
            let mut converter = FFmpegAudioConverter::try_create().ok()?;
            converter.set_output_sample_specification(format).ok()?;
            outputs.push(Output {
                format,
                converter,
                playbacks: vec![Rc::downgrade(&playback)],
            });
        }
        Some(playback)
    }

    pub(crate) fn add_encoder(&self, encoder: &Rc<AudioEncoder>) {
        let mut encoders = self.encoders.borrow_mut();
        encoders.retain(|encoder| encoder.strong_count() != 0);
        encoders.push(Rc::downgrade(encoder));
    }

    fn play_and_encode(&self, samples: &AddSamples) {
        let sample_rate = samples.sample_rate;
        let start_time = Duration::from_nanoseconds(samples.start_time_ns);
        let mut outputs = self.outputs.borrow_mut();
        let mut encoders = self.encoders.borrow_mut();
        outputs.retain_mut(Output::has_playbacks);
        encoders.retain(|encoder| encoder.strong_count() != 0);
        let channels = usize::from(samples.channel_count);
        let layout = if channels == 1 {
            ChannelMap::mono()
        } else {
            ChannelMap::stereo()
        };
        let format = SampleSpecification::new(sample_rate, layout);
        let frames_per_block = (sample_rate as usize / 50).min(AudioBlock::max_frame_count(2));
        let mut offset = 0;
        for chunk in samples
            .interleaved_samples
            .as_chunks::<{ size_of::<f32>() }>()
            .0
            .chunks(frames_per_block.wrapping_mul(channels))
        {
            let elapsed = Duration::from_time_units(offset, 1, sample_rate);
            let mut block = AudioBlock::default();
            let frames = chunk.len().checked_div(channels).unwrap();
            block.initialize_at_media_time(format, start_time + elapsed, frames);
            for (frame, input) in chunk.chunks_exact(channels).enumerate() {
                for (channel, sample) in input.iter().take(2).enumerate() {
                    let sample = f32::from_ne_bytes(*sample);
                    block.set_sample(channel, frame, if sample.is_finite() { sample } else { 0.0 });
                }
            }
            for output in outputs.iter_mut() {
                output.play(&block, samples.captured_at + elapsed);
            }
            if !encoders.is_empty() {
                let block = Arc::new(block);
                for encoder in encoders.iter().filter_map(Weak::upgrade) {
                    encoder.add_block(block.clone());
                }
            }
            offset = offset.wrapping_add(frames as i64);
        }
    }
}

impl live_audio_feed_reader::Handler for Rc<LiveAudioSource> {
    fn add_samples(&mut self, message: AddSamples) -> Result<(), Misbehavior> {
        let frame_size = usize::from(message.channel_count).wrapping_mul(size_of::<f32>());
        let size = message.interleaved_samples.len();
        if audio_sample_rate_is_outside_limits(u64::from(message.sample_rate))
            || !(1..=32).contains(&message.channel_count)
            || size == 0
            || !size.is_multiple_of(frame_size)
            || size > frame_size.wrapping_mul(message.sample_rate as usize)
            || message.start_time_ns < 0
        {
            return Err(Misbehavior("Invalid live audio block"));
        }
        self.play_and_encode(&message);
        let _ = self.feed.post(SamplesTaken {});
        Ok(())
    }
}
