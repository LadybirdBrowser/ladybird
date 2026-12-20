/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::d3d12_decode::create_process_device;
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaEvent, IMFTransform_Impl, MFT_INPUT_STREAM_INFO, MFT_MESSAGE_TYPE, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_INFO,
};
use windows::core::{Ref, implement};

#[derive(Default)]
struct FailurePlan {
    outputs_left_to_fail: AtomicU32,
    fails_every_output: AtomicBool,
    fails_the_first_output_of_a_drain: AtomicBool,
    alternating_outputs_left_to_fail: AtomicU32,
    outputs_while_alternating: AtomicU32,
    failed_output_count: AtomicU32,
}

impl FailurePlan {
    fn fails_next_output(&self) -> bool {
        let fails = self.fails_every_output.load(Ordering::SeqCst)
            || self
                .outputs_left_to_fail
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| count.checked_sub(1))
                .is_ok()
            || (self.alternating_outputs_left_to_fail.load(Ordering::SeqCst) > 0
                && self
                    .outputs_while_alternating
                    .fetch_add(1, Ordering::SeqCst)
                    .is_multiple_of(2)
                && self
                    .alternating_outputs_left_to_fail
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| count.checked_sub(1))
                    .is_ok());
        if fails {
            self.failed_output_count.fetch_add(1, Ordering::SeqCst);
        }
        fails
    }
}

// Passes everything on to a real transform, except that the output calls it is told to fail never reach it, so the
// real transform still holds the output that they would have taken.
#[implement(IMFTransform)]
struct OutputFailingTransform {
    inner: IMFTransform,
    plan: Arc<FailurePlan>,
}

#[allow(non_snake_case)]
impl IMFTransform_Impl for OutputFailingTransform_Impl {
    fn GetStreamLimits(
        &self,
        input_minimum: *mut u32,
        input_maximum: *mut u32,
        output_minimum: *mut u32,
        output_maximum: *mut u32,
    ) -> windows::core::Result<()> {
        // SAFETY: The pointers are the caller's, passed on unchanged.
        unsafe {
            self.inner
                .GetStreamLimits(input_minimum, input_maximum, output_minimum, output_maximum)
        }
    }
    fn GetStreamCount(&self, input_count: *mut u32, output_count: *mut u32) -> windows::core::Result<()> {
        // SAFETY: The pointers are the caller's, passed on unchanged.
        unsafe { self.inner.GetStreamCount(input_count, output_count) }
    }
    fn GetStreamIDs(&self, _: u32, _: *mut u32, _: u32, _: *mut u32) -> windows::core::Result<()> {
        // A transform with a fixed number of streams may answer this way.
        Err(E_NOTIMPL.into())
    }
    fn GetInputStreamInfo(&self, stream_id: u32, info: *mut MFT_INPUT_STREAM_INFO) -> windows::core::Result<()> {
        // SAFETY: The pointer is the caller's, passed on unchanged.
        unsafe { self.inner.GetInputStreamInfo(stream_id, info) }
    }
    fn GetOutputStreamInfo(&self, stream_id: u32) -> windows::core::Result<MFT_OUTPUT_STREAM_INFO> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetOutputStreamInfo(stream_id) }
    }
    fn GetAttributes(&self) -> windows::core::Result<IMFAttributes> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetAttributes() }
    }
    fn GetInputStreamAttributes(&self, stream_id: u32) -> windows::core::Result<IMFAttributes> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetInputStreamAttributes(stream_id) }
    }
    fn GetOutputStreamAttributes(&self, stream_id: u32) -> windows::core::Result<IMFAttributes> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetOutputStreamAttributes(stream_id) }
    }
    fn DeleteInputStream(&self, stream_id: u32) -> windows::core::Result<()> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.DeleteInputStream(stream_id) }
    }
    fn AddInputStreams(&self, count: u32, stream_ids: *const u32) -> windows::core::Result<()> {
        // SAFETY: The pointer is the caller's, passed on unchanged.
        unsafe { self.inner.AddInputStreams(count, stream_ids) }
    }
    fn GetInputAvailableType(&self, stream_id: u32, type_index: u32) -> windows::core::Result<IMFMediaType> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetInputAvailableType(stream_id, type_index) }
    }
    fn GetOutputAvailableType(&self, stream_id: u32, type_index: u32) -> windows::core::Result<IMFMediaType> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetOutputAvailableType(stream_id, type_index) }
    }
    fn SetInputType(&self, stream_id: u32, media_type: Ref<'_, IMFMediaType>, flags: u32) -> windows::core::Result<()> {
        // SAFETY: The media type is the caller's, passed on unchanged.
        unsafe { self.inner.SetInputType(stream_id, media_type.as_ref(), flags) }
    }
    fn SetOutputType(
        &self,
        stream_id: u32,
        media_type: Ref<'_, IMFMediaType>,
        flags: u32,
    ) -> windows::core::Result<()> {
        // SAFETY: The media type is the caller's, passed on unchanged.
        unsafe { self.inner.SetOutputType(stream_id, media_type.as_ref(), flags) }
    }
    fn GetInputCurrentType(&self, stream_id: u32) -> windows::core::Result<IMFMediaType> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetInputCurrentType(stream_id) }
    }
    fn GetOutputCurrentType(&self, stream_id: u32) -> windows::core::Result<IMFMediaType> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetOutputCurrentType(stream_id) }
    }
    fn GetInputStatus(&self, stream_id: u32) -> windows::core::Result<u32> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetInputStatus(stream_id) }
    }
    fn GetOutputStatus(&self) -> windows::core::Result<u32> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.GetOutputStatus() }
    }
    fn SetOutputBounds(&self, lower_bound: i64, upper_bound: i64) -> windows::core::Result<()> {
        // SAFETY: The inner transform is a live reference.
        unsafe { self.inner.SetOutputBounds(lower_bound, upper_bound) }
    }
    fn ProcessEvent(&self, stream_id: u32, event: Ref<'_, IMFMediaEvent>) -> windows::core::Result<()> {
        // SAFETY: The event is the caller's, passed on unchanged.
        unsafe { self.inner.ProcessEvent(stream_id, event.as_ref()) }
    }
    fn ProcessMessage(&self, message: MFT_MESSAGE_TYPE, parameter: usize) -> windows::core::Result<()> {
        if message == MFT_MESSAGE_COMMAND_DRAIN
            && self
                .plan
                .fails_the_first_output_of_a_drain
                .swap(false, Ordering::SeqCst)
        {
            self.plan.outputs_left_to_fail.fetch_add(1, Ordering::SeqCst);
        }
        // SAFETY: The parameter is the caller's, passed on unchanged.
        unsafe { self.inner.ProcessMessage(message, parameter) }
    }
    fn ProcessInput(&self, stream_id: u32, sample: Ref<'_, IMFSample>, flags: u32) -> windows::core::Result<()> {
        // SAFETY: The sample is the caller's, passed on unchanged.
        unsafe { self.inner.ProcessInput(stream_id, sample.as_ref(), flags) }
    }
    fn ProcessOutput(
        &self,
        flags: u32,
        buffer_count: u32,
        buffers: *mut MFT_OUTPUT_DATA_BUFFER,
        status: *mut u32,
    ) -> windows::core::Result<()> {
        if self.plan.fails_next_output() {
            return Err(E_FAIL.into());
        }
        // SAFETY: The caller gives an array of `buffer_count` buffers.
        let buffers = unsafe { ak::slice_from_raw_parts_mut(buffers, buffer_count as usize) };
        // SAFETY: The buffers and status are the caller's, passed on unchanged.
        unsafe { self.inner.ProcessOutput(flags, buffers, status) }
    }
}

struct FailingDecoding {
    samples: Vec<CodedFrame>,
    decoder: WindowsMediaFoundationVideoDecoder,
    plan: Arc<FailurePlan>,
    outputs: Vec<Output>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Output {
    Frame(Duration),
    Failure(DecoderErrorCategory),
}

fn open_failing_decoding(mode: Mode) -> Option<FailingDecoding> {
    let path = "./avc.mp4";
    let mut demuxed = create_demuxer_and_video_track(path);
    let mut samples = Vec::new();
    loop {
        match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => samples.push(sample),
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        }
    }
    let codec_initialization_data = samples[0].new_codec_configuration().unwrap_or_default();
    let mut decoder =
        match WindowsMediaFoundationVideoDecoder::try_create(CodecID::H264, codec_initialization_data, mode) {
            Ok(decoder) => decoder,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
                skip_unless_decoders_are_required(format_args!("Media Foundation has no decoder for H.264"));
                return None;
            }
        };
    let plan = Arc::new(FailurePlan::default());
    let inner = decoder.transform.transform.take().unwrap();
    decoder.transform.transform = Some(
        OutputFailingTransform {
            inner,
            plan: plan.clone(),
        }
        .into(),
    );
    Some(FailingDecoding {
        samples,
        decoder,
        plan,
        outputs: Vec::new(),
    })
}

impl FailingDecoding {
    fn submit(&mut self, index: usize) {
        if let Err(error) = self
            .decoder
            .receive_coded_data(&self.samples[index], DecodeIntent::Output)
        {
            self.outputs.push(Output::Failure(error.category()));
        }
    }

    // Returns whether the decoder has ended. A decoder that repeats a failure runs into the limit instead of spinning.
    fn take_outputs(&mut self) -> bool {
        for _ in 0..64 {
            match self.decoder.take_next_output(&ColorMetadata::default(), None) {
                Ok(frame) => self.outputs.push(Output::Frame(frame.timestamp())),
                Err(error) => match error.category() {
                    DecoderErrorCategory::NeedsMoreInput => return false,
                    DecoderErrorCategory::EndOfStream => return true,
                    category => self.outputs.push(Output::Failure(category)),
                },
            }
        }
        panic!("The decoder kept handing out outputs without being given input");
    }

    fn submit_and_take(&mut self, indices: std::ops::Range<usize>) {
        for index in indices {
            self.submit(index);
            assert!(!self.take_outputs());
        }
    }

    fn drain(&mut self) {
        self.decoder.signal_end_of_stream();
        assert!(self.take_outputs());
        assert!(self.take_outputs());
    }

    fn failures(&self) -> Vec<DecoderErrorCategory> {
        self.outputs
            .iter()
            .filter_map(|output| match output {
                Output::Failure(category) => Some(*category),
                Output::Frame(_) => None,
            })
            .collect()
    }

    fn frame_timestamps(&self) -> Vec<Duration> {
        self.outputs
            .iter()
            .filter_map(|output| match output {
                Output::Frame(timestamp) => Some(*timestamp),
                Output::Failure(_) => None,
            })
            .collect()
    }

    fn every_timestamp(&self) -> Vec<Duration> {
        let mut timestamps: Vec<Duration> = self.samples.iter().map(CodedFrame::presentation_timestamp).collect();
        timestamps.sort();
        timestamps
    }
}

// The real transform still holds the output of the failed call, so nothing is lost.
#[test]
fn an_output_failure_is_reported_once_and_the_frames_after_it_still_come_out() {
    let Some(mut decoding) = open_failing_decoding(Mode::Software) else {
        return;
    };
    let sample_count = decoding.samples.len();
    decoding.submit_and_take(0..10);
    decoding.plan.outputs_left_to_fail.store(1, Ordering::SeqCst);
    decoding.submit_and_take(10..sample_count);
    decoding.drain();

    assert_eq!(decoding.failures(), vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoding.frame_timestamps(), decoding.every_timestamp());
}

#[test]
fn a_transform_that_keeps_failing_fails_each_frame_it_takes_once_then_refuses_the_one_it_cannot_take() {
    let Some(mut decoding) = open_failing_decoding(Mode::Software) else {
        return;
    };
    let sample_count = decoding.samples.len();
    decoding.submit_and_take(0..10);
    decoding.plan.fails_every_output.store(true, Ordering::SeqCst);
    let mut frames_submitted_while_failing = 0;
    for index in 10..sample_count {
        decoding.submit(index);
        frames_submitted_while_failing += 1;
        if decoding.failures().last() == Some(&DecoderErrorCategory::NotImplemented) {
            break;
        }
        assert!(!decoding.take_outputs());
    }

    let failures = decoding.failures();
    let (refusal, corrupted_frames) = failures.split_last().unwrap();
    assert_eq!(*refusal, DecoderErrorCategory::NotImplemented);
    assert!(
        corrupted_frames
            .iter()
            .all(|category| *category == DecoderErrorCategory::Corrupted)
    );
    assert!(corrupted_frames.len() < frames_submitted_while_failing);
}

#[test]
fn a_drain_whose_output_fails_once_reports_it_and_still_hands_out_every_frame() {
    let Some(mut decoding) = open_failing_decoding(Mode::Software) else {
        return;
    };
    let sample_count = decoding.samples.len();
    decoding.submit_and_take(0..sample_count);
    decoding
        .plan
        .fails_the_first_output_of_a_drain
        .store(true, Ordering::SeqCst);
    decoding.drain();

    assert_eq!(decoding.failures(), vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoding.plan.failed_output_count.load(Ordering::SeqCst), 1);
    assert_eq!(decoding.frame_timestamps(), decoding.every_timestamp());
}

#[test]
fn a_drain_reports_each_output_failure_that_follows_a_frame() {
    let Some(mut decoding) = open_failing_decoding(Mode::Software) else {
        return;
    };
    let sample_count = decoding.samples.len();
    decoding.submit_and_take(0..sample_count);
    decoding
        .plan
        .alternating_outputs_left_to_fail
        .store(3, Ordering::SeqCst);
    decoding.drain();

    assert_eq!(decoding.plan.failed_output_count.load(Ordering::SeqCst), 3);
    assert_eq!(decoding.failures(), vec![DecoderErrorCategory::Corrupted; 3]);
    assert_eq!(decoding.frame_timestamps(), decoding.every_timestamp());
}

#[test]
fn a_drain_ends_once_its_output_fails_twice_in_a_row() {
    let Some(mut decoding) = open_failing_decoding(Mode::Software) else {
        return;
    };
    let sample_count = decoding.samples.len();
    decoding.submit_and_take(0..sample_count);
    decoding.plan.fails_every_output.store(true, Ordering::SeqCst);
    decoding.drain();

    assert_eq!(decoding.failures(), vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoding.plan.failed_output_count.load(Ordering::SeqCst), 2);
}

// Collecting stops while the most textures that may wait are waiting, and the frame that the transform then refuses
// stays pending. Its output is collected again once a frame has been taken.
#[test]
fn an_output_failure_while_textures_wait_to_be_taken_loses_no_frame() {
    if !create_process_device() {
        skip_unless_decoders_are_required(format_args!("No Direct3D 12 device can decode video"));
        return;
    }
    let Some(mut decoding) = open_failing_decoding(Mode::Direct3D12) else {
        return;
    };
    let sample_count = decoding.samples.len();
    let mut next_index = 0;
    while decoding.decoder.transform.pending_input.is_none() {
        assert!(next_index < sample_count);
        decoding.submit(next_index);
        next_index += 1;
    }
    assert!(decoding.decoder.completion_queue.uncollected_count() >= MAXIMUM_WAITING_TEXTURES as usize);

    decoding.plan.outputs_left_to_fail.store(1, Ordering::SeqCst);
    assert!(!decoding.take_outputs());
    assert_eq!(decoding.plan.failed_output_count.load(Ordering::SeqCst), 1);
    decoding.submit_and_take(next_index..sample_count);
    decoding.drain();

    assert_eq!(decoding.failures(), vec![DecoderErrorCategory::Corrupted]);
    assert_eq!(decoding.frame_timestamps(), decoding.every_timestamp());
}
