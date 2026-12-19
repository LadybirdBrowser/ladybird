/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_video_decoder::tests::{DemuxedTrack, demux_preferred_track};
use crate::tests::skip_unless_decoders_are_required;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::{IntSize, Size};
#[cfg(target_os = "linux")]
use libmedia_rust::test_support::{ExpectedScenePeak, ScenePeakChecker};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_surface::VideoSurface;
use std::sync::Arc;

// Decodes test files through one hardware decoder. A machine whose GPU or driver cannot decode or export a stream
// skips its test, so these only fail where decoding goes wrong.
pub(crate) type HardwareDecoderFactory = fn(CodecID, &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>>;

// A process sets its features once, so the VA-API and Vulkan tests, which share the process, set the same ones.
#[cfg(target_os = "linux")]
pub(crate) const VAAPI_AND_VULKAN_VIDEO_FEATURES: &str = "vaapi_video,vaapi_video.bundled_ffmpeg,\
     vaapi_video.bundled_ffmpeg.vp9,vaapi_video.bundled_ffmpeg.av1,vaapi_video.system_ffmpeg,vaapi_video.system_ffmpeg.h264,\
     vaapi_video.system_ffmpeg.h265,vulkan_video,vulkan_video.bundled_ffmpeg,vulkan_video.bundled_ffmpeg.direct_export,\
     vulkan_video.bundled_ffmpeg.vp9,vulkan_video.bundled_ffmpeg.av1,vulkan_video.system_ffmpeg,\
     vulkan_video.system_ffmpeg.direct_export,vulkan_video.system_ffmpeg.h264,vulkan_video.system_ffmpeg.h265";

#[derive(Clone, Copy, Debug)]
pub(crate) struct HardwareDecodedFrame {
    pub timestamp: Duration,
    pub size: Size<u32>,
    pub bit_depth: u8,
    // A DRM format on Linux, and a DXGI format on Windows.
    pub surface_format: u32,
    pub surface_size: IntSize,
}

fn surface_format_of(surface: &VideoSurface) -> u32 {
    #[cfg(target_os = "linux")]
    return surface.dma_buf().drm_format;
    #[cfg(windows)]
    {
        use crate::direct3d12::d3d12_video_device::D3D12VideoDevice;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;

        let Some(device) = D3D12VideoDevice::the() else {
            return DXGI_FORMAT_UNKNOWN.0 as u32;
        };
        let mut texture: Option<ID3D12Resource> = None;
        let handle = HANDLE(surface.shared_texture_handle().0.as_raw() as *mut std::ffi::c_void);
        // SAFETY: The process never destroys its device, `surface` keeps the handle open, and a reference is written.
        if unsafe { device.device().OpenSharedHandle(handle, &raw mut texture) }.is_err() {
            return DXGI_FORMAT_UNKNOWN.0 as u32;
        }
        let Some(texture) = texture else {
            return DXGI_FORMAT_UNKNOWN.0 as u32;
        };
        // SAFETY: `texture` holds a reference to the resource.
        unsafe { texture.GetDesc() }.Format.0 as u32
    }
}

pub(crate) struct HardwareDecoding {
    pub decoder: Box<dyn VideoDecoder>,
    pub demuxed: DemuxedTrack,
    pub given_sample_count: usize,
    // The index of the sample that the decoder refused, if it refused one.
    pub refused_sample: Option<usize>,
}

impl HardwareDecoding {
    pub fn next_frame(&mut self) -> DecoderErrorOr<Arc<VideoFrame>> {
        loop {
            let frame_result = self
                .decoder
                .take_next_output(&self.demuxed.track.video_data().color_metadata, None);
            if !frame_result
                .as_ref()
                .is_err_and(|error| error.category() == DecoderErrorCategory::NeedsMoreInput)
            {
                return frame_result;
            }

            let sample = match self.demuxed.reader.get_next_sample_for_track() {
                Ok(sample) => sample,
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }
                    self.decoder.signal_end_of_stream();
                    continue;
                }
            };
            if let Err(error) = self.decoder.receive_coded_data(&sample, DecodeIntent::Output) {
                self.refused_sample = Some(self.given_sample_count);
                return Err(error);
            }
            self.given_sample_count += 1;
        }
    }

    pub fn decode_all(&mut self, frames: &mut Vec<HardwareDecodedFrame>) -> DecoderError {
        loop {
            let frame = match self.next_frame() {
                Ok(frame) => frame,
                Err(error) => return error,
            };
            let mut decoded = HardwareDecodedFrame {
                timestamp: frame.timestamp(),
                size: frame.size(),
                bit_depth: frame.bit_depth(),
                surface_format: 0,
                surface_size: IntSize::default(),
            };
            if let Some(surface) = frame.surface() {
                decoded.surface_format = surface_format_of(surface);
                decoded.surface_size = surface.size();
            }
            frames.push(decoded);
        }
    }
}

pub(crate) fn open_video_track(path: &str) -> DemuxedTrack {
    demux_preferred_track(path, TrackType::Video)
}

pub(crate) fn open_hardware_decoding(
    acceleration_name: &str,
    path: &str,
    codec_id: CodecID,
    create_decoder: HardwareDecoderFactory,
) -> Option<HardwareDecoding> {
    let mut demuxed = open_video_track(path);

    let first_sample = demuxed.next_sample();
    let start_decoding = || -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        let codec_initialization_data = first_sample.new_codec_configuration().unwrap_or_default();
        let mut decoder = create_decoder(codec_id, codec_initialization_data)?;
        // Whether the device can decode and export the stream is only known once the first frame negotiates its format.
        decoder.receive_coded_data(&first_sample, DecodeIntent::Output)?;
        Ok(decoder)
    };
    let decoder = match start_decoding() {
        Ok(decoder) => decoder,
        Err(error) => {
            if error.category() == DecoderErrorCategory::NotImplemented {
                skip_unless_decoders_are_required(format_args!(
                    "No {acceleration_name} decoder for codec {codec_id}: {}",
                    error.description()
                ));
                return None;
            }
            panic!(
                "Could not start {acceleration_name} decoding of codec {codec_id}: {}",
                error.description()
            );
        }
    };
    Some(HardwareDecoding {
        decoder,
        demuxed,
        given_sample_count: 1,
        refused_sample: None,
    })
}

pub(crate) fn sample_count_of(path: &str) -> usize {
    let mut demuxed = open_video_track(path);
    let mut count = 0;
    loop {
        if let Err(error) = demuxed.reader.get_next_sample_for_track() {
            assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
            return count;
        }
        count += 1;
    }
}

// NVIDIA's VA-API driver exports each plane in a buffer of its own, which a decoder refuses to hand out.
pub(crate) fn skips_frames_the_driver_cannot_export(decoding: &HardwareDecoding, error: &DecoderError) -> bool {
    if decoding.refused_sample.is_some() || error.category() != DecoderErrorCategory::NotImplemented {
        return false;
    }
    skip_unless_decoders_are_required(format_args!(
        "The driver cannot export the frames: {}",
        error.description()
    ));
    true
}

pub(crate) fn expect_every_frame_exported(
    acceleration_name: &str,
    path: &str,
    codec_id: CodecID,
    create_decoder: HardwareDecoderFactory,
    bit_depth: u8,
    surface_format: u32,
) {
    let Some(mut decoding) = open_hardware_decoding(acceleration_name, path, codec_id, create_decoder) else {
        return;
    };

    let mut frames = Vec::new();
    let error = decoding.decode_all(&mut frames);
    if skips_frames_the_driver_cannot_export(&decoding, &error) {
        return;
    }
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert_eq!(frames.len(), sample_count_of(path));

    for (index, frame) in frames.iter().enumerate() {
        if index > 0 {
            assert!(frames[index - 1].timestamp < frame.timestamp);
        }
        assert_eq!(frame.bit_depth, bit_depth);
        assert_eq!(frame.surface_format, surface_format);
        assert!(frame.size.width() <= frame.surface_size.width() as u32);
        assert!(frame.size.height() <= frame.surface_size.height() as u32);
    }
}

pub(crate) fn expect_every_frame_across_a_size_change(
    acceleration_name: &str,
    path: &str,
    codec_id: CodecID,
    create_decoder: HardwareDecoderFactory,
    frame_count: usize,
    first_size: Size<u32>,
    second_size: Size<u32>,
) {
    let Some(mut decoding) = open_hardware_decoding(acceleration_name, path, codec_id, create_decoder) else {
        return;
    };

    let mut frames = Vec::new();
    let error = decoding.decode_all(&mut frames);
    if skips_frames_the_driver_cannot_export(&decoding, &error) {
        return;
    }
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert_eq!(frames.len(), frame_count);

    let mut size_changes = 0;
    for (index, frame) in frames.iter().enumerate() {
        // A larger sequence must not be decoded into the smaller one's surfaces.
        assert!(frame.size.width() <= frame.surface_size.width() as u32);
        assert!(frame.size.height() <= frame.surface_size.height() as u32);
        if index == 0 {
            continue;
        }
        assert!(frames[index - 1].timestamp < frame.timestamp);
        if frames[index - 1].size != frame.size {
            size_changes += 1;
        }
    }
    assert_eq!(size_changes, 1);
    if let (Some(first), Some(last)) = (frames.first(), frames.last()) {
        assert_eq!(first.size, first_size);
        assert_eq!(last.size, second_size);
    }
}

pub(crate) fn expect_an_inter_frame_size_change_to_need_another_decoder(
    acceleration_name: &str,
    create_decoder: HardwareDecoderFactory,
) {
    let Some(mut decoding) = open_hardware_decoding(
        acceleration_name,
        "./vp9_inter_frame_resize.webm",
        CodecID::VP9,
        create_decoder,
    ) else {
        return;
    };

    let mut frames = Vec::new();
    let error = decoding.decode_all(&mut frames);
    if skips_frames_the_driver_cannot_export(&decoding, &error) {
        return;
    }
    assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
    // The keyframe decodes, and the inter-frame after it, which changes the size, is refused.
    assert_eq!(decoding.refused_sample, Some(1));
    for frame in &frames {
        assert_eq!(frame.size, Size::<u32>::new(1280, 720));
    }

    // The base layer is large enough for desktop GPUs to accept, so the upper layers are what is refused.
    let mut svc = open_video_track("./vp9_spatial_svc_720p.webm");
    let key_picture = svc.next_sample();
    let mut decoder = create_decoder(CodecID::VP9, key_picture.new_codec_configuration().unwrap_or_default()).unwrap();
    let result = decoder.receive_coded_data(&key_picture, DecodeIntent::Output);
    assert_eq!(
        result.map_err(|error| (error.category(), error.description().to_owned())),
        Err((
            DecoderErrorCategory::NotImplemented,
            "The stream changes its format within a coded frame".to_owned()
        ))
    );
}

#[derive(Debug, PartialEq)]
pub(crate) enum DecoderEvent {
    Frame(Duration),
    Failure(DecoderErrorCategory),
}

pub(crate) fn copy_of(sample: &CodedFrame, data: &[u8], offset: Duration) -> CodedFrame {
    CodedFrame::new(
        sample.codec_id(),
        sample.presentation_timestamp() + offset,
        sample.decode_timestamp() + offset,
        sample.duration(),
        sample.flags(),
        Box::from(data),
        None,
    )
}

// Takes outputs until the decoder needs more input or has ended. Each frame given makes one event at most, so a decoder
// that repeats a failure runs into the limit instead of spinning.
pub(crate) fn take_available_outputs(
    decoder: &mut dyn VideoDecoder,
    events: &mut Vec<DecoderEvent>,
    event_limit: usize,
) -> bool {
    loop {
        assert!(
            events.len() <= event_limit,
            "The decoder made more events than frames: {events:?}"
        );
        match decoder.take_next_output(&ColorMetadata::default(), None) {
            Ok(frame) => events.push(DecoderEvent::Frame(frame.timestamp())),
            Err(error) => match error.category() {
                DecoderErrorCategory::NeedsMoreInput => return true,
                DecoderErrorCategory::EndOfStream => return false,
                category => events.push(DecoderEvent::Failure(category)),
            },
        }
    }
}

pub(crate) fn expect_a_corrupted_frame_to_be_reported_once(
    acceleration_name: &str,
    create_decoder: HardwareDecoderFactory,
) {
    let path = "./vp9_in_webm.webm";
    let Some(mut decoding) = open_hardware_decoding(acceleration_name, path, CodecID::VP9, create_decoder) else {
        return;
    };
    let mut demuxed = open_video_track(path);
    let samples: Vec<CodedFrame> = (0..sample_count_of(path)).map(|_| demuxed.next_sample()).collect();
    assert!(samples[0].is_keyframe());

    // The keyframe has gone in already. The inter frame after it is cut off in its compressed header, and the rest of
    // the stream follows, then all of it again from the keyframe.
    let offset = Duration::from_seconds(100);
    let mut frames_to_give = vec![copy_of(&samples[1], &samples[1].data()[..24], Duration::zero())];
    frames_to_give.extend(
        samples
            .iter()
            .skip(2)
            .map(|sample| copy_of(sample, sample.data(), Duration::zero())),
    );
    frames_to_give.extend(samples.iter().map(|sample| copy_of(sample, sample.data(), offset)));

    let decoder = &mut *decoding.decoder;
    let event_limit = frames_to_give.len() + 1;
    let mut events = Vec::new();
    for frame in &frames_to_give {
        take_available_outputs(decoder, &mut events, event_limit);
        if let Err(error) = decoder.receive_coded_data(frame, DecodeIntent::Output) {
            events.push(DecoderEvent::Failure(error.category()));
        }
    }
    decoder.signal_end_of_stream();
    assert!(!take_available_outputs(decoder, &mut events, event_limit));
    assert_eq!(
        decoder
            .take_next_output(&ColorMetadata::default(), None)
            .map_err(|error| error.category())
            .err(),
        Some(DecoderErrorCategory::EndOfStream)
    );

    let failures: Vec<&DecoderEvent> = events
        .iter()
        .filter(|event| matches!(event, DecoderEvent::Failure(_)))
        .collect();
    if failures.contains(&&DecoderEvent::Failure(DecoderErrorCategory::NotImplemented)) {
        skip_unless_decoders_are_required(format_args!("The driver cannot export the frames"));
        return;
    }
    assert_eq!(failures, [&DecoderEvent::Failure(DecoderErrorCategory::Corrupted)]);

    let frames: Vec<Duration> = events
        .iter()
        .filter_map(|event| match event {
            DecoderEvent::Frame(timestamp) => Some(*timestamp),
            DecoderEvent::Failure(_) => None,
        })
        .collect();
    let restarted_timestamps: Vec<Duration> = samples
        .iter()
        .map(|sample| sample.presentation_timestamp() + offset)
        .collect();
    assert!(
        frames.ends_with(&restarted_timestamps),
        "{} frames came out, of {} given",
        frames.len(),
        frames_to_give.len() + 1
    );
}

#[derive(Clone, Copy)]
pub(crate) enum FailingDecodeStep {
    // FFmpeg refuses the frame as it is sent.
    Sending,
    // FFmpeg fails the frame while receiving the shown frame before it in the same superframe.
    Receiving,
}

// Puts the frames in one VP9 superframe, whose index gives each frame's size in four bytes.
fn vp9_superframe_of(frames: &[&[u8]]) -> Vec<u8> {
    let marker = 0b1100_0000 | (3 << 3) | (frames.len() as u8 - 1);
    let mut data: Vec<u8> = frames.concat();
    data.push(marker);
    for frame in frames {
        data.extend_from_slice(&(frame.len() as u32).to_le_bytes());
    }
    data.push(marker);
    data
}

pub(crate) fn expect_a_corrupted_frame_to_come_out_in_decode_order(
    acceleration_name: &str,
    create_decoder: HardwareDecoderFactory,
    failing_step: FailingDecodeStep,
) {
    let path = "./vp9_in_webm.webm";
    let Some(mut decoding) = open_hardware_decoding(acceleration_name, path, CodecID::VP9, create_decoder) else {
        return;
    };
    let mut demuxed = open_video_track(path);
    let samples: Vec<CodedFrame> = (0..sample_count_of(path)).map(|_| demuxed.next_sample()).collect();
    assert!(samples[0].is_keyframe());

    // The keyframe and the four frames after it wait in the decoder while the fifth fails, cut off in its compressed
    // header. Then the rest of the stream follows.
    let failing_index = 5;
    let failing_frame = match failing_step {
        FailingDecodeStep::Sending => copy_of(
            &samples[failing_index],
            &samples[failing_index].data()[..24],
            Duration::zero(),
        ),
        FailingDecodeStep::Receiving => copy_of(
            &samples[failing_index - 1],
            &vp9_superframe_of(&[samples[failing_index - 1].data(), &samples[failing_index].data()[..24]]),
            Duration::zero(),
        ),
    };
    let mut frames_to_give: Vec<&CodedFrame> = samples[1..failing_index].iter().collect();
    if matches!(failing_step, FailingDecodeStep::Receiving) {
        frames_to_give.pop();
    }
    let given_before_failure = frames_to_give.len();
    frames_to_give.push(&failing_frame);
    frames_to_give.extend(&samples[failing_index + 1..]);

    let decoder = &mut *decoding.decoder;
    let event_limit = samples.len();
    let mut events = Vec::new();
    for (index, frame) in frames_to_give.iter().enumerate() {
        if index > given_before_failure {
            take_available_outputs(decoder, &mut events, event_limit);
        }
        if let Err(error) = decoder.receive_coded_data(frame, DecodeIntent::Output) {
            events.push(DecoderEvent::Failure(error.category()));
        }
    }
    decoder.signal_end_of_stream();
    assert!(!take_available_outputs(decoder, &mut events, event_limit));

    if events.contains(&DecoderEvent::Failure(DecoderErrorCategory::NotImplemented)) {
        skip_unless_decoders_are_required(format_args!("The driver cannot export the frames"));
        return;
    }
    // A superframe only puts out its last shown picture, which is the one that fails.
    let mut expected_frame_count = failing_index;
    if matches!(failing_step, FailingDecodeStep::Receiving) {
        expected_frame_count -= 1;
    }
    let mut expected_events: Vec<DecoderEvent> = samples[..expected_frame_count]
        .iter()
        .map(|sample| DecoderEvent::Frame(sample.presentation_timestamp()))
        .collect();
    expected_events.push(DecoderEvent::Failure(DecoderErrorCategory::Corrupted));
    expected_events.extend(
        samples[failing_index + 1..]
            .iter()
            .map(|sample| DecoderEvent::Frame(sample.presentation_timestamp())),
    );
    assert_eq!(events, expected_events);
}

// The file's mastering display and content light levels are only in metadata OBUs, which must survive the decoder.
pub(crate) fn expect_the_high_dynamic_range_metadata_in_the_bitstream(
    acceleration_name: &str,
    create_decoder: HardwareDecoderFactory,
) {
    let Some(mut decoding) = open_hardware_decoding(
        acceleration_name,
        "./av1_hdr_metadata_in_webm.webm",
        CodecID::AV1,
        create_decoder,
    ) else {
        return;
    };

    let frame_result = decoding.next_frame();
    if let Err(error) = &frame_result
        && skips_frames_the_driver_cannot_export(&decoding, error)
    {
        return;
    }
    let frame = frame_result.unwrap();
    let color_metadata = frame.color_metadata();
    assert!(color_metadata.content_light_level_information.is_some());
    if let Some(information) = color_metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1005);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }
    assert!(color_metadata.mastering_display_color_volume.is_some());
    if let Some(volume) = color_metadata.mastering_display_color_volume {
        assert!((f64::from(volume.maximum_luminance) - 1000.0).abs() <= 0.000_000_5);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn expect_scene_peaks_of_every_frame(
    acceleration_name: &str,
    path: &str,
    expected_scene_peaks: &[ExpectedScenePeak],
    create_decoder: HardwareDecoderFactory,
) {
    let mut scene_peaks = ScenePeakChecker::new(expected_scene_peaks);
    let Some(mut decoding) = open_hardware_decoding(acceleration_name, path, CodecID::H265, create_decoder) else {
        return;
    };

    let mut frame_count = 0;
    loop {
        let frame = match decoding.next_frame() {
            Ok(frame) => frame,
            Err(error) => {
                if skips_frames_the_driver_cannot_export(&decoding, &error) {
                    return;
                }
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
        frame_count += 1;
    }
    assert_eq!(frame_count, expected_scene_peaks.len());
    scene_peaks.expect_every_frame_checked();
}
