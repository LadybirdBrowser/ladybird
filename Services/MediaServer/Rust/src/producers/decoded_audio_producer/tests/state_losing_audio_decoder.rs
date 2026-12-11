/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::decoder_registrations::audio_decoders;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use std::sync::{Arc, Condvar, Mutex};

struct AudioDecoderStateLossState {
    written_block_count: usize,
    state_was_lost: bool,
    holds_decoding: bool,
    decoding_is_held: bool,
}

// Tells a StateLosingAudioDecoder when to lose its state, and holds the decoding that follows until the test resumes
// it.
pub struct AudioDecoderStateLoss {
    mutex: Mutex<AudioDecoderStateLossState>,
    state_changed: Condvar,
    block_index_that_loses_state: usize,
}

impl AudioDecoderStateLoss {
    pub fn new(block_index_that_loses_state: usize) -> Arc<Self> {
        Arc::new(Self {
            mutex: Mutex::new(AudioDecoderStateLossState {
                written_block_count: 0,
                state_was_lost: false,
                holds_decoding: true,
                decoding_is_held: false,
            }),
            state_changed: Condvar::new(),
            block_index_that_loses_state,
        })
    }

    pub fn wait_until_decoding_is_held_after_the_loss(&self, timeout: Duration) -> bool {
        let state = self.mutex.lock().unwrap();
        !self
            .state_changed
            .wait_timeout_while(state, timeout.to_std_duration(), |state| !state.decoding_is_held)
            .unwrap()
            .1
            .timed_out()
    }

    pub fn resume_decoding(&self) {
        let mut state = self.mutex.lock().unwrap();
        state.holds_decoding = false;
        self.state_changed.notify_all();
    }
}

static STATE_LOSS_FOR_NEW_DECODERS: Mutex<Option<Arc<AudioDecoderStateLoss>>> = Mutex::new(None);

// Decodes with the first installed decoder that accepts the codec, but reports that it lost its state once, instead of
// writing the block at the chosen index.
pub struct StateLosingAudioDecoder {
    state_loss: Arc<AudioDecoderStateLoss>,
    inner: Box<dyn AudioDecoder>,
}

impl StateLosingAudioDecoder {
    // Decoders created while this is set lose their state there; the installed registration is skipped otherwise.
    pub fn set_state_loss_for_new_decoders(state_loss: Option<Arc<AudioDecoderStateLoss>>) {
        *STATE_LOSS_FOR_NEW_DECODERS.lock().unwrap() = state_loss;
    }

    pub fn registrations() -> &'static [AudioDecoderRegistration] {
        static REGISTRATIONS: [AudioDecoderRegistration; 1] = [AudioDecoderRegistration::Functions {
            capabilities: StateLosingAudioDecoder::capabilities,
            create: StateLosingAudioDecoder::create,
        }];
        &REGISTRATIONS
    }

    fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if STATE_LOSS_FOR_NEW_DECODERS.lock().unwrap().is_none() {
            return None;
        }
        for registration in audio_decoders() {
            let capabilities = registration.capabilities(&CodecQuery::new(codec));
            if capabilities.is_some() {
                return capabilities;
            }
        }
        None
    }

    fn create(
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
        let state_loss = STATE_LOSS_FOR_NEW_DECODERS.lock().unwrap().clone();
        let Some(state_loss) = state_loss else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No test is losing decoder state",
            ));
        };
        for registration in audio_decoders() {
            let inner = registration.create(codec_id, sample_specification, codec_initialization_data);
            if let Ok(inner) = inner {
                return Ok(Box::new(StateLosingAudioDecoder { state_loss, inner }));
            }
        }
        Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No installed decoder accepts the codec",
        ))
    }
}

impl AudioDecoder for StateLosingAudioDecoder {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        {
            let mut state = self.state_loss.mutex.lock().unwrap();
            while state.state_was_lost && state.holds_decoding {
                state.decoding_is_held = true;
                self.state_loss.state_changed.notify_all();
                state = self.state_loss.state_changed.wait(state).unwrap();
            }
        }
        self.inner.receive_coded_data(coded_frame)
    }

    fn signal_end_of_stream(&mut self) {
        self.inner.signal_end_of_stream();
    }

    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        {
            let mut state = self.state_loss.mutex.lock().unwrap();
            if !state.state_was_lost && state.written_block_count == self.state_loss.block_index_that_loses_state {
                state.state_was_lost = true;
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsResubmission,
                    "The decoder lost its state",
                ));
            }
        }
        self.inner.write_next_block(block)?;
        let mut state = self.state_loss.mutex.lock().unwrap();
        state.written_block_count += 1;
        Ok(())
    }

    fn flush(&mut self) {
        self.inner.flush();
    }

    fn name(&self) -> String {
        "State-losing test decoder".to_string()
    }
}
