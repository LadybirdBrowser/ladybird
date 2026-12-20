/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use crate::audio_encoder::AudioEncoder;
use crate::decoders::ffi::FFmpegAudioConverter;
use crate::live_demuxer::LiveDemuxer;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use std::rc::{Rc, Weak};
use std::sync::Arc;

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

#[derive(Default)]
pub(crate) struct LiveAudioSource {
    outputs: Vec<Output>,
    encoders: Vec<Weak<AudioEncoder>>,
}

impl LiveAudioSource {
    pub(crate) fn add_playback(&mut self, demuxer: Arc<LiveDemuxer>) -> Option<Rc<AudioPlayback>> {
        self.outputs.retain_mut(Output::has_playbacks);
        let format = demuxer.audio_data().sample_specification;
        let playback = Rc::new(AudioPlayback(demuxer));
        if let Some(output) = self.outputs.iter_mut().find(|output| output.format == format) {
            output.playbacks.push(Rc::downgrade(&playback));
        } else {
            let mut converter = FFmpegAudioConverter::try_create().ok()?;
            converter.set_output_sample_specification(format).ok()?;
            self.outputs.push(Output {
                format,
                converter,
                playbacks: vec![Rc::downgrade(&playback)],
            });
        }
        Some(playback)
    }

    pub(crate) fn add_encoder(&mut self, encoder: &Rc<AudioEncoder>) {
        self.encoders.retain(|encoder| encoder.strong_count() != 0);
        self.encoders.push(Rc::downgrade(encoder));
    }

    pub(crate) fn add_samples(
        &mut self,
        captured_at: MonotonicTime,
        start_time: Duration,
        sample_rate: u32,
        channel_count: u8,
        samples: &[u8],
    ) {
        self.outputs.retain_mut(Output::has_playbacks);
        self.encoders.retain(|encoder| encoder.strong_count() != 0);
        let channels = usize::from(channel_count);
        let layout = if channels == 1 {
            ChannelMap::mono()
        } else {
            ChannelMap::stereo()
        };
        let format = SampleSpecification::new(sample_rate, layout);
        let frames_per_block = (sample_rate as usize / 50).min(AudioBlock::max_frame_count(2));
        let mut offset = 0;
        for chunk in samples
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
            for output in &mut self.outputs {
                output.play(&block, captured_at + elapsed);
            }
            if !self.encoders.is_empty() {
                let block = Arc::new(block);
                for encoder in self.encoders.iter().filter_map(Weak::upgrade) {
                    encoder.add_block(block.clone());
                }
            }
            offset = offset.wrapping_add(frames as i64);
        }
    }
}
