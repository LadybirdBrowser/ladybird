/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::raw_yuv_video_decoder::VideoFramePool;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

// What a test sets on a decoder it has handed over to the pair.
#[derive(Default)]
pub(crate) struct Script {
    // The frames a decoder holds back, as one that reorders its pictures does until more have arrived.
    pub held_back_frame_count: usize,
    pub refuses_coded_data: bool,
    // Even a frame decoded only to be referenced counts.
    pub refuses_coded_data_while_a_frame_waits: bool,
    pub flush_count: usize,
    pub received_frame_count: usize,
    // The frames received next that are decoded but never handed out, as a hidden frame is.
    pub hidden_frame_count: usize,
    pub storage_freed_callback: Option<StorageFreedCallback>,
    pub decode_completed_callback: Option<DecodeCompletedCallback>,
}

struct DecodedFrame {
    timestamp: Duration,
    is_output: bool,
}

// Hands out a blank frame for every coded frame it was given to output, in the order they came.
pub(crate) struct ScriptedVideoDecoder {
    script: Arc<Mutex<Script>>,
    frame_pool: VideoFramePool,
    frames: VecDeque<DecodedFrame>,
    reached_end_of_stream: bool,
}

impl ScriptedVideoDecoder {
    const FRAME_SIZE: Size<u32> = Size::new(16, 16);

    pub(crate) fn new(script: &Arc<Mutex<Script>>) -> Self {
        Self {
            script: script.clone(),
            frame_pool: VideoFramePool::create().unwrap(),
            frames: VecDeque::new(),
            reached_end_of_stream: false,
        }
    }

    fn frame_is_ready(&self) -> bool {
        if self.frames.is_empty() {
            return false;
        }
        self.reached_end_of_stream || self.frames.len() > self.script.lock().unwrap().held_back_frame_count
    }

    fn output_is_ready(&self) -> bool {
        self.frame_is_ready() && self.frames.front().unwrap().is_output
    }
}

impl VideoDecoder for ScriptedVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.script.lock().unwrap().storage_freed_callback = callback;
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.script.lock().unwrap().decode_completed_callback = callback;
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.output_is_ready()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        if self.script.lock().unwrap().refuses_coded_data {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "The decoder refuses its stream",
            ));
        }
        if self.script.lock().unwrap().refuses_coded_data_while_a_frame_waits && self.frame_is_ready() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "A decoded frame waits to be taken",
            ));
        }
        let mut script = self.script.lock().unwrap();
        script.received_frame_count += 1;
        if script.hidden_frame_count > 0 {
            script.hidden_frame_count -= 1;
            return Ok(());
        }
        self.frames.push_back(DecodedFrame {
            timestamp: coded_frame.presentation_timestamp(),
            is_output: intent == DecodeIntent::Output,
        });
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.reached_end_of_stream = true;
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        _: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        while self.frame_is_ready() && !self.frames.front().unwrap().is_output {
            self.frames.pop_front();
        }
        if !self.output_is_ready() {
            if self.reached_end_of_stream {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "Every frame has been taken",
                ));
            }
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "No frame is ready",
            ));
        }
        let byte_count = (Self::FRAME_SIZE.width() * Self::FRAME_SIZE.height() * 3 / 2) as usize;
        let Some(buffer) = self.frame_pool.try_acquire(byte_count) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video frame slot is held elsewhere",
            ));
        };
        Ok(Arc::new(VideoFrame::new(
            self.frames.pop_front().unwrap().timestamp,
            Duration::from_milliseconds(10),
            Self::FRAME_SIZE,
            8,
            Subsampling::yuv420(),
            *container_color_metadata,
            buffer.into_storage(),
            None,
        )))
    }

    fn flush(&mut self) {
        self.frames.clear();
        self.reached_end_of_stream = false;
        self.script.lock().unwrap().flush_count += 1;
    }

    fn name(&self) -> String {
        "Scripted test decoder".to_string()
    }
}

struct Pair {
    color: Arc<Mutex<Script>>,
    alpha: Arc<Mutex<Script>>,
    decoders: PairedVideoDecoders,
}

impl Pair {
    fn new() -> Self {
        let color = Arc::new(Mutex::new(Script::default()));
        let alpha = Arc::new(Mutex::new(Script::default()));
        let decoders = PairedVideoDecoders::new(
            Box::new(ScriptedVideoDecoder::new(&color)),
            Box::new(ScriptedVideoDecoder::new(&alpha)),
        );
        Self { color, alpha, decoders }
    }
}

fn coded_frame_at(milliseconds: i64) -> CodedFrame {
    let timestamp = Duration::from_milliseconds(milliseconds);
    CodedFrame::new(
        CodecID::H265,
        timestamp,
        timestamp,
        Duration::from_milliseconds(10),
        FrameFlags::None,
        vec![0u8; 1].into_boxed_slice(),
        None,
    )
}

fn receive_frame_with_alpha(decoders: &mut PairedVideoDecoders, milliseconds: i64) -> DecoderErrorOr<()> {
    let color = coded_frame_at(milliseconds);
    let alpha = coded_frame_at(milliseconds);
    decoders.receive_coded_data(&color, Some(&alpha), DecodeIntent::Output)
}

fn receive_frame_without_alpha(decoders: &mut PairedVideoDecoders, milliseconds: i64) -> DecoderErrorOr<()> {
    decoders.receive_coded_data(&coded_frame_at(milliseconds), None, DecodeIntent::Output)
}

fn take_next_output(decoders: &mut PairedVideoDecoders) -> DecoderErrorOr<Output> {
    decoders.take_next_output(&ColorMetadata::default(), None)
}

fn expect_no_output_without_more_input(decoders: &mut PairedVideoDecoders) {
    let output = take_next_output(decoders);
    assert!(output.is_err());
    if let Err(error) = output {
        assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
    }
}

#[test]
fn frames_are_handed_out_with_the_alpha_frame_of_their_timestamp() {
    let mut pair = Pair::new();
    for milliseconds in [0, 10, 20] {
        receive_frame_with_alpha(&mut pair.decoders, milliseconds).unwrap();
    }

    for milliseconds in [0, 10, 20] {
        let output = take_next_output(&mut pair.decoders).unwrap();
        assert_eq!(output.color.timestamp(), Duration::from_milliseconds(milliseconds));
        assert!(output.alpha.is_some());
        if let Some(alpha) = &output.alpha {
            assert_eq!(alpha.timestamp(), output.color.timestamp());
        }
    }
    expect_no_output_without_more_input(&mut pair.decoders);
}

#[test]
fn a_frame_submitted_without_alpha_is_handed_out_without_an_alpha_frame() {
    let mut pair = Pair::new();
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();
    receive_frame_without_alpha(&mut pair.decoders, 10).unwrap();
    receive_frame_with_alpha(&mut pair.decoders, 20).unwrap();

    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
    let without_alpha = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(without_alpha.color.timestamp(), Duration::from_milliseconds(10));
    assert!(without_alpha.alpha.is_none());
    // The alpha frame that was ready meanwhile is the next frame's.
    let with_alpha = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(with_alpha.color.timestamp(), Duration::from_milliseconds(20));
    assert!(with_alpha.alpha.is_some());
}

#[test]
fn a_frame_waits_for_its_alpha_frame_to_be_decoded() {
    let mut pair = Pair::new();
    pair.alpha.lock().unwrap().held_back_frame_count = 1;
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();

    // The frame's colour is ready, but its alpha takes another coded frame to come out.
    expect_no_output_without_more_input(&mut pair.decoders);
    assert!(!pair.decoders.has_any_decode_in_progress());

    receive_frame_with_alpha(&mut pair.decoders, 10).unwrap();
    assert!(pair.decoders.has_any_decode_in_progress());
    let output = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(output.color.timestamp(), Duration::zero());
    assert!(output.alpha.is_some());
}

#[test]
fn the_end_of_the_stream_brings_out_the_frames_held_back() {
    let mut pair = Pair::new();
    pair.alpha.lock().unwrap().held_back_frame_count = 1;
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();
    receive_frame_with_alpha(&mut pair.decoders, 10).unwrap();
    pair.decoders.signal_end_of_stream();

    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
    let end = take_next_output(&mut pair.decoders);
    assert!(end.is_err());
    if let Err(error) = end {
        assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    }
}

// A seek decodes the frames before its target only to be referenced, and the alpha decoder has to be emptied of those
// as much as the colour decoder is.
#[test]
fn frames_decoded_only_for_reference_are_taken_from_both_decoders() {
    let mut pair = Pair::new();
    pair.color.lock().unwrap().refuses_coded_data_while_a_frame_waits = true;
    pair.alpha.lock().unwrap().refuses_coded_data_while_a_frame_waits = true;

    for milliseconds in (0..30).step_by(10) {
        let color = coded_frame_at(milliseconds);
        let alpha = coded_frame_at(milliseconds);
        pair.decoders
            .receive_coded_data(&color, Some(&alpha), DecodeIntent::Reference)
            .unwrap();
        expect_no_output_without_more_input(&mut pair.decoders);
    }

    receive_frame_with_alpha(&mut pair.decoders, 30).unwrap();
    let output = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(output.color.timestamp(), Duration::from_milliseconds(30));
    assert!(output.alpha.is_some());
}

#[test]
fn either_decoder_refusing_its_stream_is_reported_as_it_was() {
    {
        let mut pair = Pair::new();
        pair.alpha.lock().unwrap().refuses_coded_data = true;
        let result = receive_frame_with_alpha(&mut pair.decoders, 0);
        assert!(result.is_err());
        if let Err(error) = result {
            assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
        }
    }
    {
        let mut pair = Pair::new();
        pair.color.lock().unwrap().refuses_coded_data = true;
        let result = receive_frame_with_alpha(&mut pair.decoders, 0);
        assert!(result.is_err());
        if let Err(error) = result {
            assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
        }
    }
}

#[test]
fn a_flush_forgets_the_frames_of_both_decoders() {
    let mut pair = Pair::new();
    pair.alpha.lock().unwrap().held_back_frame_count = 1;
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();
    receive_frame_without_alpha(&mut pair.decoders, 10).unwrap();
    // The colour of the first frame is held here while its alpha is awaited.
    expect_no_output_without_more_input(&mut pair.decoders);

    pair.decoders.flush();
    assert_eq!(pair.color.lock().unwrap().flush_count, 1);
    assert_eq!(pair.alpha.lock().unwrap().flush_count, 1);
    expect_no_output_without_more_input(&mut pair.decoders);

    // A frame at the timestamp of one that was submitted without alpha before the flush has alpha now.
    receive_frame_with_alpha(&mut pair.decoders, 10).unwrap();
    receive_frame_with_alpha(&mut pair.decoders, 20).unwrap();
    let output = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(output.color.timestamp(), Duration::from_milliseconds(10));
    assert!(output.alpha.is_some());
}

#[test]
fn the_callbacks_of_both_decoders_reach_the_one_given_to_the_pair() {
    let mut pair = Pair::new();
    let storage_freed_count = Arc::new(AtomicUsize::new(0));
    let decode_completed_count = Arc::new(AtomicUsize::new(0));
    let counted_storage_freed_count = storage_freed_count.clone();
    pair.decoders.set_storage_freed_callback(Some(Box::new(move || {
        counted_storage_freed_count.fetch_add(1, Ordering::SeqCst);
    })));
    let counted_decode_completed_count = decode_completed_count.clone();
    pair.decoders
        .set_decode_completed_callback(Some(Box::new(move |_: DecodeCompletion| {
            counted_decode_completed_count.fetch_add(1, Ordering::SeqCst);
        })));

    (pair.color.lock().unwrap().storage_freed_callback.as_ref().unwrap())();
    (pair.alpha.lock().unwrap().storage_freed_callback.as_ref().unwrap())();
    (pair.color.lock().unwrap().decode_completed_callback.as_ref().unwrap())(DecodeCompletion::ProducedOutput);
    (pair.alpha.lock().unwrap().decode_completed_callback.as_ref().unwrap())(DecodeCompletion::ProducedOutput);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 2);
    assert_eq!(decode_completed_count.load(Ordering::SeqCst), 2);
}

#[test]
fn a_frame_never_handed_out_does_not_take_the_alpha_from_a_later_frame_of_its_timestamp() {
    let mut pair = Pair::new();
    // The first frame is decoded only for reference after it was submitted for output, as a seek would have it.
    receive_frame_without_alpha(&mut pair.decoders, 0).unwrap();
    pair.decoders.flush();

    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();
    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
}

#[test]
fn a_colour_frame_that_waits_for_its_alpha_does_not_keep_the_colour_decoder_from_more_data() {
    let mut pair = Pair::new();
    pair.color.lock().unwrap().refuses_coded_data_while_a_frame_waits = true;
    pair.alpha.lock().unwrap().held_back_frame_count = 2;

    for milliseconds in [0, 10, 20] {
        receive_frame_with_alpha(&mut pair.decoders, milliseconds).unwrap();
        if milliseconds < 20 {
            expect_no_output_without_more_input(&mut pair.decoders);
        }
    }

    let output = take_next_output(&mut pair.decoders).unwrap();
    assert_eq!(output.color.timestamp(), Duration::zero());
    assert!(output.alpha.is_some());
}

#[test]
fn a_frame_never_handed_out_leaves_the_record_of_alpha_to_the_frame_of_its_timestamp() {
    let mut pair = Pair::new();
    // A hidden frame comes without alpha and is never handed out, and the frame shown after it has its timestamp.
    pair.color.lock().unwrap().hidden_frame_count = 1;
    receive_frame_without_alpha(&mut pair.decoders, 0).unwrap();
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();

    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
}

#[test]
fn frames_of_one_timestamp_keep_whether_each_had_alpha() {
    let mut pair = Pair::new();
    receive_frame_with_alpha(&mut pair.decoders, 0).unwrap();
    receive_frame_without_alpha(&mut pair.decoders, 0).unwrap();

    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_some());
    assert!(take_next_output(&mut pair.decoders).unwrap().alpha.is_none());
}
