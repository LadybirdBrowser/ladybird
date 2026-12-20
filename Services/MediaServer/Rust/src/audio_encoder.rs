/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use crate::connection_from_client::{ClientConnection, ConnectionFromClient};
use crate::decoders::ffi::FFmpegAudioConverter;
use crate::ipc_types::media_client::messages;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_encoder::FFmpegAudioEncoder;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

const MAXIMUM_WAIT: Duration = Duration::from_milliseconds(100);

#[derive(Default)]
struct State {
    blocks: VecDeque<Arc<AudioBlock>>,
    duration: Duration,
    frames_in_flight: usize,
    stopped: bool,
}

struct Queue {
    state: Mutex<State>,
    wake: Condvar,
}

pub(crate) struct AudioEncoder {
    queue: Arc<Queue>,
}

impl AudioEncoder {
    pub(crate) fn try_create(
        id: u64,
        connection: Arc<ClientConnection>,
        owner: LoopBoundWeak<ConnectionFromClient>,
    ) -> Option<Rc<Self>> {
        let queue = Arc::new(Queue {
            state: Mutex::default(),
            wake: Condvar::new(),
        });
        let worker = queue.clone();
        if let Err(error) = std::thread::Builder::new().name("AudioEncoder".into()).spawn(move || {
            if let Err(error) = worker.run(id, connection) {
                ak::dbgln!("AudioEncoder: Unable to initialize encoder: {}", error.description());
                owner.post(move |owner| {
                    // A destroyed encoder's ID may already belong to another sender.
                    if !worker.state.lock().unwrap().stopped {
                        owner.audio_encoder_failed(id);
                    }
                });
            }
        }) {
            ak::dbgln!("AudioEncoder: Unable to start encoder thread: {error}");
            return None;
        }
        Some(Rc::new(Self { queue }))
    }

    pub(crate) fn frame_taken(&self) {
        let mut state = self.queue.state.lock().unwrap();
        state.frames_in_flight = state.frames_in_flight.saturating_sub(1);
    }

    pub(crate) fn add_block(&self, block: Arc<AudioBlock>) {
        let mut state = self.queue.state.lock().unwrap();
        if state.stopped {
            return;
        }
        state.duration += block.media_time_duration();
        state.blocks.push_back(block);
        // Bound the number too, even if a renderer gives just one sample at a time.
        while state.duration > MAXIMUM_WAIT || state.blocks.len() > 160 {
            let dropped = state.blocks.pop_front().unwrap();
            state.duration -= dropped.media_time_duration();
        }
        self.queue.wake.notify_one();
    }
}

impl Drop for AudioEncoder {
    fn drop(&mut self) {
        self.queue.state.lock().unwrap().stopped = true;
        self.queue.wake.notify_one();
    }
}

impl Queue {
    fn next_block(&self) -> Option<Arc<AudioBlock>> {
        let mut state = self.state.lock().unwrap();
        while !state.stopped && state.blocks.is_empty() {
            state = self.wake.wait(state).unwrap();
        }
        if state.stopped {
            return None;
        }
        let block = state.blocks.pop_front().unwrap();
        state.duration -= block.media_time_duration();
        Some(block)
    }

    fn post(&self, connection: &ClientConnection, encoder_id: u64, first_sample_index: u64, data: Vec<u8>) {
        // Serialize posting with destruction, since the renderer may reuse the ID.
        let mut state = self.state.lock().unwrap();
        if state.stopped || state.frames_in_flight >= 5 {
            return;
        }
        let message = messages::AudioFrameEncoded {
            encoder_id,
            first_sample_index,
            encoded_at: MonotonicTime::now(),
            data,
        };
        if connection.post(message).is_ok() {
            state.frames_in_flight = state.frames_in_flight.wrapping_add(1);
        }
    }

    fn run(&self, encoder_id: u64, connection: Arc<ClientConnection>) -> DecoderErrorOr<()> {
        const RATE: u32 = 48_000;
        const FRAME_SIZE: usize = 960;
        let format = SampleSpecification::new(RATE, ChannelMap::stereo());
        let mut encoder = FFmpegAudioEncoder::create(CodecID::Opus, format, 64_000)?;
        if encoder.frame_size() != FRAME_SIZE {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "Unexpected Opus frame size",
            ));
        }
        let mut converter = libmedia_rust::decoder_try_alloc!(FFmpegAudioConverter::try_create());

        let mut frame = AudioBlock::default();
        frame.initialize_at_frame_index(format, 0, FRAME_SIZE);
        let mut filled = 0;
        let mut first_sample_index = 0;
        let mut input_format = SampleSpecification::default();
        let mut expected_start = None;
        let mut converted = AudioBlock::default();
        while let Some(block) = self.next_block() {
            // The producer's clock includes blocks dropped on either side of the connection.
            // Reconfiguring the resampler discards any samples still delayed in the old format.
            if block.sample_specification() != &input_format
                || expected_start.is_none_or(|start: Duration| {
                    (block.media_time_start() - start).to_nanoseconds().unsigned_abs() > 1
                })
            {
                input_format = *block.sample_specification();
                converter.flush();
                filled = 0;
                first_sample_index = block.media_time_start().to_time_units(1, RATE);
            }
            // Preserve a mono signal at full gain by duplicating it after resampling.
            let output = SampleSpecification::new(RATE, *input_format.channel_map());
            if converter.set_output_sample_specification(output).is_err() || converter.push_block(&block).is_err() {
                expected_start = None;
                continue;
            }
            expected_start = Some(block.media_time_end());
            while converter.retrieve_block(&mut converted).is_ok() {
                for index in 0..converted.frame_count() {
                    for channel in 0..2 {
                        let input = if converted.channel_count() == 1 { 0 } else { channel };
                        let sample = converted.sample(input, index);
                        frame.set_sample(
                            channel,
                            filled,
                            if sample.is_finite() {
                                sample.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            },
                        );
                    }
                    filled = filled.wrapping_add(1);
                    if filled != FRAME_SIZE {
                        continue;
                    }
                    filled = 0;
                    frame.set_first_frame_index(first_sample_index);
                    let index = first_sample_index as u64;
                    first_sample_index = first_sample_index.wrapping_add(FRAME_SIZE as i64);
                    let Ok(packets) = encoder.encode(&frame) else {
                        continue;
                    };
                    for data in packets {
                        self.post(&connection, encoder_id, index, data);
                    }
                }
            }
        }
        Ok(())
    }
}
