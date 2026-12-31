/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decode_completion_queue::DecodeCompletionQueue;
use crate::direct3d12::d3d12_video_device::D3D12VideoDevice;
use crate::ffi::VideoFramePool;
use crate::platform_features::{PlatformFeature, process_feature_is_enabled};
use crate::video_bitstream_analysis::VideoBitstreamAnalysis;
use crate::video_surface_budget::VideoSurfaceBudget;
use crate::video_surface_cache::VideoSurfaceCache;
use crate::windows_media_foundation::{
    OutputStreamInfo, ProcessedOutput, create_decoder_transform, create_input_sample, duration_from_sample_time,
    output_stream_info, process_output, sample_time_from_duration, set_first_acceptable_output_type,
    start_media_foundation,
};
use ak::ScopeGuard;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parse_configuration_record};
use libmedia_rust::codecs::nal_unit::{NALUnitFraming, NALUnitIterator, configuration_is_annex_b};
use libmedia_rust::codecs::stream_format_tracker::StreamFormatTracker;
use libmedia_rust::codecs::{h264, h265};
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::frame_plane_layout;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, LazyLock, Mutex};
use windows::Win32::Foundation::{CloseHandle, HANDLE, TRUE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::{D3D12_HEAP_FLAG_SHARED, ID3D12Resource};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFD3D12SynchronizationObjectCommands, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaType, IMFSample,
    IMFTransform, MF_D3D12_RESOURCE, MF_D3D12_SYNCHRONIZATION_OBJECT, MF_E_NOTACCEPTING, MF_LOW_LATENCY,
    MF_MT_D3D_RESOURCE_VERSION, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SA_D3D12_HEAP_FLAGS, MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT,
    MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, MFCreateDXGIDeviceManager, MFCreateMediaType, MFMediaType_Video,
    MFSampleExtension_CleanPoint, MFSampleExtension_Discontinuity, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFVideoArea,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoFormat_P010,
    MFVideoInterlace_MixedInterlaceOrProgressive,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{GUID, Interface, PCWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    // Decodes on the process's Direct3D 12 device, into textures.
    Direct3D12,
    // Decodes in software, into buffers.
    Software,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Point {
    x: u32,
    y: u32,
}

// What the transform's output stream currently produces, which can change between any two frames.
#[derive(Clone, Copy)]
struct OutputFormat {
    bit_depth: u8,
    // The buffers are padded out to the decoder's block size, and the aperture is the part that is displayed.
    frame_size: Size<u32>,
    aperture_offset: Point,
    aperture_size: Size<u32>,
    default_stride: i32,
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            bit_depth: 8,
            frame_size: Size::default(),
            aperture_offset: Point::default(),
            aperture_size: Size::default(),
            default_stride: 0,
        }
    }
}

#[derive(Clone)]
struct DecodedOutput {
    sample: IMFSample,
    format: OutputFormat,
    timestamp: Duration,
    duration: Duration,
    high_dynamic_range_metadata: ColorMetadata,
}

// SAFETY: Media Foundation samples are free-threaded, and every decoder thread is in the multithreaded apartment.
unsafe impl Send for DecodedOutput {}

// An event that this owns.
struct ReadyEvent(HANDLE);

impl Drop for ReadyEvent {
    fn drop(&mut self) {
        // SAFETY: The event is this one's, and nothing waits on it once it is dropped.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Copy)]
struct EventToWaitOn(HANDLE);

// SAFETY: The decoder stops its completion thread before it closes the event.
unsafe impl Send for EventToWaitOn {}

struct CachedTexture {
    _texture: ID3D12Resource,
}

struct Transform {
    transform: Option<IMFTransform>,
    output_format: OutputFormat,
    // Absent until the transform has accepted an output type.
    output_stream_info: Option<OutputStreamInfo>,

    // The rest are only used when the transform decodes into textures.
    // Signaled once the output being completed has been decoded.
    _ready_event: Option<ReadyEvent>,
    decoder_thread_ready_event: Option<ReadyEvent>,
    // The transform recycles its textures, so each is shared once and its surface is handed out again. The textures are
    // kept alive alongside, so that none of them can be freed while the cache names it.
    surface_cache: VideoSurfaceCache,
    textures_in_surface_cache: Vec<CachedTexture>,
    // A sample that the transform has not taken yet. It refuses input while it holds an output, which stays in it while
    // the most outputs that may wait have been taken out, so the sample is given again once one of those is handed out.
    pending_input: Option<IMFSample>,
    pending_input_awaits_drain: bool,
}

impl Transform {
    fn new(ready_event: Option<ReadyEvent>, decoder_thread_ready_event: Option<ReadyEvent>) -> Self {
        Self {
            transform: None,
            output_format: OutputFormat::default(),
            output_stream_info: None,
            _ready_event: ready_event,
            decoder_thread_ready_event,
            surface_cache: VideoSurfaceCache::default(),
            textures_in_surface_cache: Vec::new(),
            pending_input: None,
            pending_input_awaits_drain: false,
        }
    }

    fn created_transform(&self) -> &IMFTransform {
        self.transform.as_ref().unwrap()
    }
}

// Media Foundation hands frames back in presentation order, once nothing decoded later could precede them.
type CompletionQueue = DecodeCompletionQueue<DecodedOutput, DecodedOutput>;

#[derive(Clone, Copy)]
struct SubmittedFrame {
    sample_time: i64,
    timestamp: Duration,
    duration: Duration,
    intent: DecodeIntent,
    high_dynamic_range_metadata: ColorMetadata,
}

// The transform takes input without limit, so input waits until fewer than this many frames are decoding.
const MAXIMUM_FRAMES_DECODING: usize = 2;

// The in-box H.264 decoder allocates only this many textures beyond those it decodes from, and stalls for good, with no
// error, once every one is held. So besides the frames held elsewhere, only a few are taken out of it to wait here.
const MAXIMUM_WAITING_TEXTURES: u32 = 4;
const OUTPUT_TEXTURE_COUNT: u32 = VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT + MAXIMUM_WAITING_TEXTURES;

// Keeps a decoded texture out of the transform's pool, so that it is not decoded over while it is held anywhere.
struct DecodedSampleContents {
    _sample: IMFSample,
}

// SAFETY: Media Foundation samples are free-threaded, and this only holds a reference to one.
unsafe impl Send for DecodedSampleContents {}
// SAFETY: Nothing is called on the sample through this.
unsafe impl Sync for DecodedSampleContents {}

fn input_subtype_for_codec(codec_id: CodecID) -> Option<GUID> {
    match codec_id {
        CodecID::H264 => Some(MFVideoFormat_H264),
        CodecID::H265 => Some(MFVideoFormat_HEVC),
        _ => None,
    }
}

fn create_input_type(subtype: &GUID, coded_size: Option<Size<u32>>) -> Option<IMFMediaType> {
    // SAFETY: The function takes nothing, and returns the type it creates.
    let media_type = unsafe { MFCreateMediaType() }.ok()?;
    // SAFETY: `media_type` holds a reference to the type, and each key and GUID is a constant.
    unsafe { media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }.ok()?;
    // SAFETY: `media_type` holds a reference to the type, and the key and the subtype outlive the call.
    unsafe { media_type.SetGUID(&MF_MT_SUBTYPE, subtype) }.ok()?;
    // SAFETY: `media_type` holds a reference to the type, and the key is a constant.
    unsafe {
        media_type.SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32,
        )
    }
    .ok()?;
    if let Some(coded_size) = coded_size {
        let packed_size = (u64::from(coded_size.width()) << 32) | u64::from(coded_size.height());
        // SAFETY: `media_type` holds a reference to the type, and the key is a constant.
        unsafe { media_type.SetUINT64(&MF_MT_FRAME_SIZE, packed_size) }.ok()?;
    }
    Some(media_type)
}

// The HEVC decoder refuses to produce any output format, or to take input, until it is told the picture size.
fn coded_size_from_configuration(codec_id: CodecID, configuration: &[u8]) -> Option<Size<u32>> {
    if codec_id != CodecID::H265 {
        return None;
    }
    let sets = h265::parse_parameter_sets_from_configuration_record(configuration)?;
    for nal_unit in sets.sequence {
        if let Some(sequence_set) = h265::parse_sequence_parameter_set(nal_unit) {
            return Some(Size::new(
                sequence_set.pic_width_in_luma_samples,
                sequence_set.pic_height_in_luma_samples,
            ));
        }
    }
    None
}

// Drivers remove the device when pictures narrower or shorter than this are decoded into textures.
const MINIMUM_TEXTURE_DIMENSION: u32 = 144;

fn refuse_size_that_cannot_be_decoded_into_textures(codec_id: CodecID, size: Size<u32>) -> DecoderErrorOr<()> {
    if size.width() >= MINIMUM_TEXTURE_DIMENSION && size.height() >= MINIMUM_TEXTURE_DIMENSION {
        return Ok(());
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!(
            "Media Foundation cannot decode {}x{} {} into textures",
            size.width(),
            size.height(),
            codec_id
        ),
    ))
}

fn can_decode_into_textures(codec: &ParsedCodec) -> bool {
    // A process with no device has not necessarily set its features up either.
    let Some(device) = D3D12VideoDevice::the() else {
        return false;
    };
    let mut feature = PlatformFeature::D3D12VideoMediaFoundationH265;
    if codec.codec_id() == CodecID::H264 {
        feature = PlatformFeature::D3D12VideoMediaFoundationH264;
    }
    if !process_feature_is_enabled(feature) {
        return false;
    }
    device.end_process_if_removed();
    device.decodes(codec)
}

fn create_device_manager() -> DecoderErrorOr<IMFDXGIDeviceManager> {
    let mut reset_token: u32 = 0;
    let mut device_manager: Option<IMFDXGIDeviceManager> = None;
    // SAFETY: The function writes the token and the device manager it creates.
    let created = unsafe { MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut device_manager) };
    let (Ok(()), Some(device_manager)) = (created, device_manager) else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to create a Media Foundation device manager",
        ));
    };
    let cannot_decode_on_the_device = || {
        DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Media Foundation cannot decode on the Direct3D 12 device",
        )
    };
    let Some(device) = D3D12VideoDevice::the() else {
        return Err(cannot_decode_on_the_device());
    };
    // SAFETY: `device_manager` holds a reference, the process never destroys its device, and the manager takes another.
    if unsafe { device_manager.ResetDevice(device.device(), reset_token) }.is_err() {
        return Err(cannot_decode_on_the_device());
    }
    Ok(device_manager)
}

fn prepare_transform_to_decode_into_textures(transform: &IMFTransform, device_manager: &IMFDXGIDeviceManager) -> bool {
    // SAFETY: The borrowed `transform` holds a reference to the transform.
    let Ok(attributes) = (unsafe { transform.GetAttributes() }) else {
        return false;
    };
    // The output sample count has to be set before the transform is given its input type.
    // SAFETY: `attributes` holds a reference to the attributes, and the key is a constant.
    if unsafe { attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, OUTPUT_TEXTURE_COUNT) }.is_err() {
        return false;
    }
    // SAFETY: `attributes` holds a reference to the attributes, and the key is a constant.
    if unsafe { attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, OUTPUT_TEXTURE_COUNT) }.is_err() {
        return false;
    }
    // Otherwise the H.264 decoder holds on to dozens of frames before handing any out, more than its textures allow.
    // SAFETY: `attributes` holds a reference to the attributes, and the key is a constant.
    if unsafe { attributes.SetUINT32(&MF_LOW_LATENCY, TRUE.0 as u32) }.is_err() {
        return false;
    }
    // SAFETY: `transform` and `device_manager` hold references, and the transform takes a reference to the manager.
    if unsafe { transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, device_manager.as_raw() as usize) }.is_err() {
        return false;
    }

    // Only a texture in a shared heap has a handle that another process can open it through.
    // SAFETY: The borrowed `transform` holds a reference to the transform.
    let Ok(output_attributes) = (unsafe { transform.GetOutputStreamAttributes(0) }) else {
        return false;
    };
    // SAFETY: `output_attributes` holds a reference to the attributes, and the key is a constant.
    unsafe { output_attributes.SetUINT32(&MF_SA_D3D12_HEAP_FLAGS, D3D12_HEAP_FLAG_SHARED.0 as u32) }.is_ok()
}

fn create_transform(
    codec_id: CodecID,
    coded_size: Option<Size<u32>>,
    device_manager: Option<&IMFDXGIDeviceManager>,
) -> DecoderErrorOr<IMFTransform> {
    let Some(subtype) = input_subtype_for_codec(codec_id) else {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Media Foundation has no decoder for codec {codec_id}"),
        ));
    };

    let Some(input_type) = create_input_type(&subtype, coded_size) else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to create a Media Foundation media type",
        ));
    };
    let Some(device_manager) = device_manager else {
        return create_decoder_transform(codec_id, &input_type, None);
    };
    create_decoder_transform(
        codec_id,
        &input_type,
        Some(&|transform: &IMFTransform| prepare_transform_to_decode_into_textures(transform, device_manager)),
    )
}

// Whatever keeps a stream from being decoded into textures leaves it to the decoders tried after this one.
fn cannot_decode_into_textures(codec_id: CodecID, error: &DecoderError) -> DecoderError {
    DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!(
            "Media Foundation cannot decode {codec_id} into textures: {}",
            error.description()
        ),
    )
}

fn create_texture_transform(
    codec_id: CodecID,
    coded_size: Option<Size<u32>>,
    codec: &ParsedCodec,
) -> DecoderErrorOr<IMFTransform> {
    if !can_decode_into_textures(codec) {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The Direct3D 12 device does not decode the stream",
        ));
    }
    if codec_id == CodecID::H265 && coded_size.is_none() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The configuration names no HEVC picture size",
        ));
    }
    if let Some(coded_size) = coded_size {
        refuse_size_that_cannot_be_decoded_into_textures(codec_id, coded_size)?;
    }
    // The transform keeps a reference to the device manager.
    let device_manager = create_device_manager()?;
    create_transform(codec_id, coded_size, Some(&device_manager))
}

fn profile_is_decodable(codec: &ParsedCodec) -> bool {
    match codec.codec_id() {
        CodecID::H264 => {
            let Some(parameters) = codec.h264_parameters() else {
                return true;
            };
            let Some(profile) = parameters.profile() else {
                return false;
            };
            // The decoder Windows ships handles 8-bit 4:2:0 only.
            matches!(
                profile,
                h264::Profile::Baseline | h264::Profile::Main | h264::Profile::High
            )
        }
        CodecID::H265 => {
            let Some(parameters) = codec.h265_parameters() else {
                return true;
            };
            let Some(profile) = parameters.profile() else {
                return false;
            };
            matches!(profile, h265::Profile::Main | h265::Profile::Main10)
        }
        _ => false,
    }
}

fn output_subtype_is_usable(subtype: &GUID) -> bool {
    *subtype == MFVideoFormat_NV12 || *subtype == MFVideoFormat_P010
}

fn texture_buffer_of(sample: &IMFSample) -> Option<IMFDXGIBuffer> {
    // SAFETY: The borrowed `sample` holds a reference to the sample.
    let buffer = unsafe { sample.GetBufferByIndex(0) }.ok()?;
    buffer.cast::<IMFDXGIBuffer>().ok()
}

fn wait_for_texture_to_be_decoded(texture_buffer: &IMFDXGIBuffer, ready_event: HANDLE) -> DecoderErrorOr<()> {
    let mut synchronization: *mut c_void = std::ptr::null_mut();
    // SAFETY: The borrowed `texture_buffer` holds a reference, and the call writes a reference to the interface.
    let found = unsafe {
        texture_buffer.GetUnknown(
            &MF_D3D12_SYNCHRONIZATION_OBJECT,
            &IMFD3D12SynchronizationObjectCommands::IID,
            &raw mut synchronization,
        )
    };
    if found.is_err() || synchronization.is_null() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Media Foundation did not say when its texture would be decoded",
        ));
    }
    // SAFETY: The call wrote a reference to the interface, which this takes.
    let synchronization = unsafe { IMFD3D12SynchronizationObjectCommands::from_raw(synchronization) };
    // SAFETY: `synchronization` holds a reference, and the decoder closes the event only after waits on it end.
    if unsafe { synchronization.SignalEventOnResourceReady(ready_event) }.is_err() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Unknown,
            "Could not wait for Media Foundation to decode a frame",
        ));
    }
    // Unbounded, like FFmpeg's own waits, so that a stalled device is recovered from by restarting the process.
    // SAFETY: The decoder closes the event only after the thread that waits on it has stopped waiting.
    if unsafe { WaitForSingleObject(ready_event, INFINITE) } != WAIT_OBJECT_0 {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Unknown,
            "Could not wait for Media Foundation to decode a frame",
        ));
    }
    Ok(())
}

fn wait_until_decoded(sample: &IMFSample, ready_event: HANDLE) -> DecoderErrorOr<()> {
    // Software decoding produces its output synchronously from ProcessOutput.
    let Some(texture_buffer) = texture_buffer_of(sample) else {
        return Ok(());
    };
    let result = wait_for_texture_to_be_decoded(&texture_buffer, ready_event);
    // A removed device signals that every texture is ready, and fails anything else asked of it.
    if let Some(device) = D3D12VideoDevice::the() {
        device.end_process_if_removed();
    }
    result
}

fn append_annex_b_nal_unit(buffer: &mut Vec<u8>, nal_unit: &[u8]) -> DecoderErrorOr<()> {
    const START_CODE: [u8; 4] = [0, 0, 0, 1];
    libmedia_rust::decoder_try_alloc!(buffer.try_reserve(START_CODE.len()));
    buffer.extend_from_slice(&START_CODE);
    libmedia_rust::decoder_try_alloc!(buffer.try_reserve(nal_unit.len()));
    buffer.extend_from_slice(nal_unit);
    Ok(())
}

// Activating a transform to answer this costs enough that the answer is worth keeping.
static SUPPORT_BY_CODEC: LazyLock<Mutex<HashMap<CodecID, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

// Decodes the codecs we cannot ship decoders for through the ones Windows provides as Media Foundation transforms. A
// transform can hand out a frame before it has finished decoding, so a thread of the decoder's own waits for each one
// to finish and hands it out.
pub struct WindowsMediaFoundationVideoDecoder {
    codec_id: CodecID,
    transform: Transform,
    completion_queue: CompletionQueue,
    frame_pool: VideoFramePool,
    // Only present when the transform decodes into textures, which are handed out instead of being copied.
    surface_budget: Option<Arc<VideoSurfaceBudget>>,

    nal_unit_framing: NALUnitFraming,
    // The transform never sees the configuration record, so its parameter sets are sent ahead of each keyframe.
    annex_b_parameter_sets: Vec<u8>,
    // Also follows the stream's HDR metadata.
    format_tracker: Box<StreamFormatTracker>,
    bitstream_analysis: VideoBitstreamAnalysis,

    // Ordered by sample time, which is how the transform hands frames back.
    submitted_frames: Vec<SubmittedFrame>,
    draining: bool,
    drained: bool,
    output_failure_was_reported: bool,
    // Input only resumes after a drain through a flush, and the transform expects the first sample after either to be
    // marked as following a gap.
    next_input_is_discontinuous: bool,
}

// SAFETY: The transform and samples are free-threaded, and the decoder is used from one thread at a time.
unsafe impl Send for WindowsMediaFoundationVideoDecoder {}

impl WindowsMediaFoundationVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec, mode: Mode) -> Option<DecoderCapabilities> {
        input_subtype_for_codec(codec.codec_id())?;
        if !profile_is_decodable(codec) {
            return None;
        }
        if mode == Mode::Direct3D12 && !can_decode_into_textures(codec) {
            return None;
        }

        start_media_foundation().ok()?;
        let mut support_by_codec = SUPPORT_BY_CODEC.lock().unwrap();
        let is_supported = *support_by_codec
            .entry(codec.codec_id())
            .or_insert_with(|| create_transform(codec.codec_id(), None, None).is_ok());
        if !is_supported {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: mode == Mode::Direct3D12,
        })
    }

    pub fn try_create(
        codec_id: CodecID,
        codec_initialization_data: &[u8],
        mode: Mode,
    ) -> DecoderErrorOr<WindowsMediaFoundationVideoDecoder> {
        start_media_foundation()?;
        let coded_size = coded_size_from_configuration(codec_id, codec_initialization_data);
        let configured_codec =
            parse_configuration_record(codec_id, codec_initialization_data).unwrap_or(ParsedCodec::new(codec_id));

        let mut ready_event = None;
        let mut decoder_thread_ready_event = None;
        let mut surface_budget = None;
        if mode == Mode::Direct3D12 {
            // SAFETY: The event has no attributes or name, and is returned for this to own.
            let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) };
            ready_event = event.ok().filter(|event| !event.is_invalid()).map(ReadyEvent);
            // SAFETY: The event has no attributes or name, and is returned for this to own.
            let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) };
            decoder_thread_ready_event = event.ok().filter(|event| !event.is_invalid()).map(ReadyEvent);
            if ready_event.is_none() || decoder_thread_ready_event.is_none() {
                let error = DecoderError::with_description(
                    DecoderErrorCategory::Unknown,
                    "Could not create an event to wait for decoding with",
                );
                return Err(cannot_decode_into_textures(codec_id, &error));
            }
            surface_budget = Some(VideoSurfaceBudget::new());
        }
        let completion_queue = CompletionQueue::new();

        let frame_pool = VideoFramePool::create().map_err(|error| {
            DecoderError::format(
                DecoderErrorCategory::Memory,
                format_args!("Failed to create a video frame pool: {error}"),
            )
        })?;

        let format_tracker = StreamFormatTracker::create(&configured_codec, codec_initialization_data)?;
        let bitstream_analysis = VideoBitstreamAnalysis::new(codec_id, codec_initialization_data, false)?;

        let event_to_wait_on = EventToWaitOn(ready_event.as_ref().map_or(HANDLE::default(), |event| event.0));
        let mut decoder = WindowsMediaFoundationVideoDecoder {
            codec_id,
            transform: Transform::new(ready_event, decoder_thread_ready_event),
            completion_queue,
            frame_pool,
            surface_budget,
            nal_unit_framing: NALUnitFraming::AnnexB,
            annex_b_parameter_sets: Vec::new(),
            format_tracker,
            bitstream_analysis,
            submitted_frames: Vec::new(),
            draining: false,
            drained: false,
            output_failure_was_reported: false,
            next_input_is_discontinuous: false,
        };
        decoder.apply_codec_configuration(codec_initialization_data)?;
        // The HEVC decoder has to be told the picture size, which only the frames give without a configuration record.
        if codec_id != CodecID::H265 || !configuration_is_annex_b(codec_id, codec_initialization_data) {
            decoder.set_up_transform(coded_size, &configured_codec)?;
        }

        decoder.completion_queue.start(
            "MFDecode",
            Box::new(move |output: &mut DecodedOutput| -> DecoderErrorOr<DecodedOutput> {
                let event_to_wait_on = event_to_wait_on;
                wait_until_decoded(&output.sample, event_to_wait_on.0)?;
                Ok(output.clone())
            }),
        )?;
        Ok(decoder)
    }

    fn set_up_transform(&mut self, coded_size: Option<Size<u32>>, codec: &ParsedCodec) -> DecoderErrorOr<()> {
        if self.surface_budget.is_some() {
            let transform = create_texture_transform(self.codec_id, coded_size, codec)
                .map_err(|error| cannot_decode_into_textures(self.codec_id, &error))?;
            self.transform.transform = Some(transform);
        } else {
            self.transform.transform = Some(create_transform(self.codec_id, coded_size, None)?);
        }
        // Some decoders refuse every output format until they have seen input, so this is retried when they ask.
        let _ = self.negotiate_output_format();
        Ok(())
    }

    fn apply_codec_configuration(&mut self, configuration: &[u8]) -> DecoderErrorOr<()> {
        self.annex_b_parameter_sets.clear();
        // Frames without a configuration record are already in the format of Annex B, with their parameter sets.
        if configuration.is_empty() {
            self.nal_unit_framing = NALUnitFraming::AnnexB;
            return Ok(());
        }

        let mut append_all = |nal_units: &[&[u8]]| -> DecoderErrorOr<()> {
            for nal_unit in nal_units {
                append_annex_b_nal_unit(&mut self.annex_b_parameter_sets, nal_unit)?;
            }
            Ok(())
        };

        match self.codec_id {
            CodecID::H264 => {
                let Some(sets) = h264::parse_parameter_sets_from_configuration_record(configuration) else {
                    return Err(DecoderError::corrupted("Invalid H.264 configuration record"));
                };
                self.nal_unit_framing = NALUnitFraming::LengthPrefixed(sets.nal_unit_length_size);
                append_all(&sets.sequence)?;
                append_all(&sets.picture)?;
                Ok(())
            }
            CodecID::H265 => {
                let Some(sets) = h265::parse_parameter_sets_from_configuration_record(configuration) else {
                    return Err(DecoderError::corrupted("Invalid H.265 configuration record"));
                };
                self.nal_unit_framing = NALUnitFraming::LengthPrefixed(sets.nal_unit_length_size);
                append_all(&sets.video)?;
                append_all(&sets.sequence)?;
                append_all(&sets.picture)?;
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    // The transform starts decoding a new size as soon as it is given the frame, before it asks for an output type that
    // could be refused, so the sizes are checked on the way in.
    fn refuse_sizes_that_cannot_be_decoded_into_textures(
        &self,
        format_tracking: &DecoderErrorOr<bool>,
    ) -> DecoderErrorOr<()> {
        // The transform may decode pictures whose size cannot be read here, so those are refused too.
        if let Err(error) = format_tracking {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!(
                    "Could not follow the format of the {} stream: {}",
                    self.codec_id,
                    error.description()
                ),
            ));
        }
        let Some(size) = self.format_tracker.picture_size() else {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("Could not read the picture size of the {} stream", self.codec_id),
            ));
        };
        refuse_size_that_cannot_be_decoded_into_textures(self.codec_id, size.to_type())
    }

    fn annex_b_access_unit_for(&self, coded_frame: &CodedFrame, nal_unit_length_size: u8) -> DecoderErrorOr<Vec<u8>> {
        let mut access_unit = Vec::new();
        if coded_frame.is_keyframe() {
            libmedia_rust::decoder_try_alloc!(access_unit.try_reserve(self.annex_b_parameter_sets.len()));
            access_unit.extend_from_slice(&self.annex_b_parameter_sets);
        }
        libmedia_rust::decoder_try_alloc!(access_unit.try_reserve(coded_frame.data().len()));

        let mut iterator = NALUnitIterator::new(coded_frame.data(), nal_unit_length_size);
        for nal_unit in iterator.by_ref() {
            append_annex_b_nal_unit(&mut access_unit, nal_unit)?;
        }
        if iterator.has_error() {
            return Err(DecoderError::corrupted("Invalid NAL unit length"));
        }
        Ok(access_unit)
    }

    fn give_pending_input_to_transform(&mut self) -> DecoderErrorOr<()> {
        if self.transform.pending_input_awaits_drain {
            self.collect_available_outputs()?;
            if self.transform.pending_input_awaits_drain {
                return Ok(());
            }
        }

        let sample = self.transform.pending_input.clone().unwrap();
        // SAFETY: `self.transform` and `sample` hold references, and the transform takes another to the sample.
        let mut result = unsafe { self.transform.created_transform().ProcessInput(0, &sample, 0) };
        if result.as_ref().is_err_and(|error| error.code() == MF_E_NOTACCEPTING) {
            // The transform takes no more input until the output it is holding has been taken.
            self.collect_available_outputs()?;
            // SAFETY: `self.transform` and `sample` hold references, and the transform takes another to the sample.
            result = unsafe { self.transform.created_transform().ProcessInput(0, &sample, 0) };
            if result.as_ref().is_err_and(|error| error.code() == MF_E_NOTACCEPTING) {
                // Collecting stops while the waiting textures are at their maximum, so the transform still holds output.
                if self.surface_budget.is_some()
                    && self.completion_queue.uncollected_count() >= MAXIMUM_WAITING_TEXTURES as usize
                {
                    return Ok(());
                }
                self.transform.pending_input = None;
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "Media Foundation decoder takes no input though its output has been collected",
                ));
            }
        }
        self.transform.pending_input = None;
        if result.is_ok() {
            self.output_failure_was_reported = false;
        }
        if let Err(error) = result {
            if self.surface_budget.is_some()
                && let Some(device) = D3D12VideoDevice::the()
            {
                device.end_process_if_removed();
            }
            // Collecting output may have retired frames ahead of this one.
            // SAFETY: `sample` holds a reference to the sample.
            let sample_time = unsafe { sample.GetSampleTime() }.unwrap_or(0);
            if let Some(index) = self.index_of_submitted_frame(sample_time) {
                self.submitted_frames.remove(index);
            }
            return self.completion_queue.record_failure_if_corrupted(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!(
                    "Media Foundation decoder rejected a frame with result {:#x}",
                    error.code().0 as u32
                ),
            ));
        }
        Ok(())
    }

    fn negotiate_output_format(&mut self) -> DecoderErrorOr<()> {
        let decodes_into_textures = self.surface_budget.is_some();
        let output_type = set_first_acceptable_output_type(
            self.transform.created_transform(),
            &output_subtype_is_usable,
            Some(&|output_type: &IMFMediaType| {
                if decodes_into_textures {
                    // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
                    let _ = unsafe { output_type.SetUINT32(&MF_MT_D3D_RESOURCE_VERSION, MF_D3D12_RESOURCE.0 as u32) };
                }
            }),
        )?;
        // The textures of the old format are not decoded into again.
        self.transform.surface_cache.clear();
        self.transform.textures_in_surface_cache.clear();
        // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
        let subtype = unsafe { output_type.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or(GUID::zeroed());

        let mut format = OutputFormat {
            bit_depth: if subtype == MFVideoFormat_P010 { 10 } else { 8 },
            ..OutputFormat::default()
        };

        // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
        if let Ok(packed_size) = unsafe { output_type.GetUINT64(&MF_MT_FRAME_SIZE) } {
            format.frame_size = Size::new((packed_size >> 32) as u32, packed_size as u32);
        }
        format.aperture_size = format.frame_size;

        let mut aperture_bytes = [0u8; size_of::<MFVideoArea>()];
        // SAFETY: `output_type` holds a reference, the key is a constant, and the call writes no more than it is given.
        if unsafe { output_type.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut aperture_bytes, None) }.is_ok() {
            // SAFETY: The array is the size of an MFVideoArea, and every bit pattern is a valid MFVideoArea.
            let aperture = unsafe { std::ptr::read_unaligned(aperture_bytes.as_ptr().cast::<MFVideoArea>()) };
            let offset_x = i32::from(aperture.OffsetX.value).max(0);
            let offset_y = i32::from(aperture.OffsetY.value).max(0);
            let aperture_width = (aperture.Area.cx as u32).min(
                format
                    .frame_size
                    .width()
                    .wrapping_sub((offset_x as u32).min(format.frame_size.width())),
            );
            let aperture_height = (aperture.Area.cy as u32).min(
                format
                    .frame_size
                    .height()
                    .wrapping_sub((offset_y as u32).min(format.frame_size.height())),
            );
            format.aperture_offset = Point {
                x: offset_x as u32,
                y: offset_y as u32,
            };
            format.aperture_size = Size::new(aperture_width, aperture_height);
        }

        // A size that the checks on the way in missed is still refused before any of its frames go out.
        if self.surface_budget.is_some() {
            refuse_size_that_cannot_be_decoded_into_textures(self.codec_id, format.frame_size)?;
        }

        // SAFETY: `output_type` holds a reference to the type, and the key is a constant.
        if let Ok(default_stride) = unsafe { output_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
            format.default_stride = default_stride as i32;
        }

        let stream_info = output_stream_info(self.transform.created_transform())?;
        self.transform.output_format = format;

        // The HEVC decoder crashes if told that streaming begins before it has an output format.
        let was_streaming = self.transform.output_stream_info.is_some();
        self.transform.output_stream_info = Some(stream_info);
        if !was_streaming {
            let transform = self.transform.created_transform();
            // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
            let started = unsafe {
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).is_ok()
                    && transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).is_ok()
            };
            if !started {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Unknown,
                    "Media Foundation decoder refused to start streaming",
                ));
            }
        }
        Ok(())
    }

    fn collect_available_outputs(&mut self) -> DecoderErrorOr<()> {
        if self.drained {
            return Ok(());
        }
        let Err(error) = self.collect_outputs_from_transform() else {
            self.output_failure_was_reported = false;
            return Ok(());
        };
        // A corrupted output with nothing gone in or come out since the last one is the same failure.
        if error.category() != DecoderErrorCategory::Corrupted
            || !std::mem::replace(&mut self.output_failure_was_reported, true)
        {
            return self.completion_queue.record_failure_if_corrupted(error);
        }
        // The transform is stuck, so waiting on its drain would never end.
        if self.transform.pending_input_awaits_drain {
            self.finish_draining_before_pending_input();
        }
        if self.draining {
            self.drained = true;
            self.completion_queue.enqueue_end_of_stream();
        }
        Ok(())
    }

    fn collect_outputs_from_transform(&mut self) -> DecoderErrorOr<()> {
        if self.transform.transform.is_none() {
            return Ok(());
        }
        loop {
            if self.surface_budget.is_some()
                && self.completion_queue.uncollected_count() >= MAXIMUM_WAITING_TEXTURES as usize
            {
                return Ok(());
            }
            let processed_output = process_output(
                self.transform.created_transform(),
                self.transform.output_stream_info.as_ref(),
            );
            if processed_output.is_err()
                && self.surface_budget.is_some()
                && let Some(device) = D3D12VideoDevice::the()
            {
                device.end_process_if_removed();
            }
            let sample = match processed_output? {
                ProcessedOutput::NeedsMoreInput => {
                    if self.transform.pending_input_awaits_drain {
                        self.finish_draining_before_pending_input();
                    }
                    // A draining transform that wants input has handed out everything it had.
                    if self.draining && !self.drained {
                        self.drained = true;
                        self.completion_queue.enqueue_end_of_stream();
                    }
                    return Ok(());
                }
                ProcessedOutput::OutputTypeNeeded => {
                    self.negotiate_output_format()?;
                    continue;
                }
                ProcessedOutput::Sample(sample) => sample,
            };
            self.output_failure_was_reported = false;

            // SAFETY: `sample` holds a reference to the sample.
            let sample_time = unsafe { sample.GetSampleTime() }.unwrap_or(0);
            // SAFETY: `sample` holds a reference to the sample.
            let sample_duration = unsafe { sample.GetSampleDuration() }.unwrap_or(0);

            let submitted_frame_index = self.index_of_submitted_frame(sample_time);
            let mut submitted_frame = SubmittedFrame {
                sample_time,
                timestamp: duration_from_sample_time(sample_time),
                duration: duration_from_sample_time(sample_duration),
                intent: DecodeIntent::Output,
                high_dynamic_range_metadata: ColorMetadata::default(),
            };
            if let Some(submitted_frame_index) = submitted_frame_index {
                submitted_frame = self.submitted_frames[submitted_frame_index];
            }
            self.retire_submitted_frames_through(submitted_frame_index);
            if submitted_frame.intent == DecodeIntent::Reference {
                if self.surface_budget.is_some() {
                    let ready_event = self.transform.decoder_thread_ready_event.as_ref();
                    wait_until_decoded(&sample, ready_event.map_or(HANDLE::default(), |event| event.0))?;
                }
                continue;
            }

            let decoded_output = DecodedOutput {
                sample,
                format: self.transform.output_format,
                timestamp: submitted_frame.timestamp,
                duration: submitted_frame.duration,
                high_dynamic_range_metadata: submitted_frame.high_dynamic_range_metadata,
            };
            self.completion_queue.enqueue(decoded_output);
        }
    }

    fn index_of_submitted_frame(&self, sample_time: i64) -> Option<usize> {
        self.submitted_frames
            .iter()
            .position(|submitted_frame| submitted_frame.sample_time == sample_time)
    }

    fn retire_submitted_frames_through(&mut self, index: Option<usize>) {
        // Frames come out in presentation order, so any earlier one still waiting was dropped by the decoder.
        if let Some(index) = index {
            self.submitted_frames.drain(..=index);
        }
    }

    fn copy_output_into_frame_pool(
        &self,
        output: &DecodedOutput,
        container_color_metadata: &ColorMetadata,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let format = &output.format;
        let subsampling = Subsampling::yuv420();
        let size = format.aperture_size.to_type();

        let layout = frame_plane_layout(size, format.bit_depth, subsampling, false).map_err(|error| {
            DecoderError::format(
                DecoderErrorCategory::Invalid,
                format_args!("Failed to compute video frame plane layout: {error}"),
            )
        })?;

        let Some(mut acquired_slot) = self.frame_pool.try_acquire(layout.total_byte_count) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video frame slot is held elsewhere",
            ));
        };

        // SAFETY: `output.sample` holds a reference to the sample.
        let Ok(buffer) = (unsafe { output.sample.ConvertToContiguousBuffer() }) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Failed to read a Media Foundation output sample",
            ));
        };

        let mut scanline_zero: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        let mut buffer_length: u32 = 0;
        let buffer_2d = buffer.cast::<IMF2DBuffer>().ok();
        let locked_2d = buffer_2d.as_ref().is_some_and(|buffer_2d| {
            // SAFETY: `buffer_2d` holds a reference to the buffer, and the call writes the first line and the pitch.
            unsafe { buffer_2d.Lock2D(&raw mut scanline_zero, &raw mut pitch) }.is_ok()
        });
        if !locked_2d {
            // SAFETY: `buffer` holds a reference to the buffer, and the call writes its memory and its current length.
            if unsafe { buffer.Lock(&raw mut scanline_zero, None, Some(&raw mut buffer_length)) }.is_err() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Memory,
                    "Failed to lock a Media Foundation output buffer",
                ));
            }
            let component_size: u32 = if format.bit_depth > 8 { 2 } else { 1 };
            pitch = if format.default_stride != 0 {
                format.default_stride
            } else {
                format.frame_size.width().wrapping_mul(component_size) as i32
            };
        }
        let _unlock_buffer = ScopeGuard::new(|| {
            if locked_2d {
                if let Some(buffer_2d) = &buffer_2d {
                    // SAFETY: `buffer_2d` holds a reference to the buffer, which was locked above.
                    let _ = unsafe { buffer_2d.Unlock2D() };
                }
            } else {
                // SAFETY: `buffer` holds a reference to the buffer, which was locked above.
                let _ = unsafe { buffer.Unlock() };
            }
        });

        if pitch <= 0 {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Bottom-up Media Foundation output is not supported",
            ));
        }

        // Each line holds one luma sample, or one interleaved pair of chroma samples, for every column.
        let component_size: usize = if format.bit_depth > 8 { 2 } else { 1 };
        let source_pitch = pitch as usize;
        let chroma_plane_offset = source_pitch.wrapping_mul(format.frame_size.height() as usize);
        let chroma_size = subsampling.subsampled_size(format.aperture_size);
        let chroma_offset = Point {
            x: format.aperture_offset.x / 2,
            y: format.aperture_offset.y / 2,
        };
        let required_length = chroma_plane_offset
            .wrapping_add(source_pitch.wrapping_mul(chroma_offset.y.wrapping_add(chroma_size.height()) as usize));
        if !locked_2d && (buffer_length as usize) < required_length {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Media Foundation output buffer is too small for its format",
            ));
        }

        assert!(layout.total_byte_count <= acquired_slot.size());
        let destination = acquired_slot.as_mut_ptr();
        let y_plane_offset: usize = 0;
        let u_plane_offset = layout.u_offset;
        let v_plane_offset = layout.v_offset;

        // P010 keeps its 10 bits in the high end of each 16-bit sample, while our frames keep them in the low end.
        let sample_shift: u32 = if format.bit_depth > 8 {
            16u32.wrapping_sub(u32::from(format.bit_depth))
        } else {
            0
        };
        // The source must hold a sample of the component size, and the destination must have room for one.
        unsafe fn copy_sample(source: *const u8, destination: *mut u8, component_size: usize, sample_shift: u32) {
            if component_size == 1 {
                // SAFETY: The caller passes a source and a destination of one byte.
                unsafe { *destination = *source };
                return;
            }
            // SAFETY: The caller passes a source of two bytes.
            let mut value = unsafe { std::ptr::read_unaligned(source.cast::<u16>()) };
            value >>= sample_shift;
            // SAFETY: The caller passes a destination of two bytes.
            unsafe { std::ptr::write_unaligned(destination.cast::<u16>(), value) };
        }

        let luma_line_size = (format.aperture_size.width() as usize).wrapping_mul(component_size);
        for row in 0..format.aperture_size.height() {
            let source_offset = source_pitch
                .wrapping_mul(format.aperture_offset.y.wrapping_add(row) as usize)
                .wrapping_add((format.aperture_offset.x as usize).wrapping_mul(component_size));
            let destination_offset = y_plane_offset.wrapping_add((row as usize).wrapping_mul(luma_line_size));
            assert!(destination_offset.wrapping_add(luma_line_size) <= layout.y_size);
            // SAFETY: The locked buffer holds the visible part of every line of the luma plane.
            let source = unsafe { scanline_zero.add(source_offset) };
            if sample_shift == 0 {
                // SAFETY: The source line holds the line size, and the destination line is within the luma plane.
                let source_line = unsafe { ak::slice_from_raw_parts(source.cast_const(), luma_line_size) };
                acquired_slot.copy_from(destination_offset, source_line);
                continue;
            }
            for column in 0..format.aperture_size.width() as usize {
                let column_offset = column.wrapping_mul(component_size);
                // SAFETY: The column is within the source line and within the destination line.
                unsafe {
                    copy_sample(
                        source.add(column_offset),
                        destination.add(destination_offset.wrapping_add(column_offset)),
                        component_size,
                        sample_shift,
                    );
                }
            }
        }

        let chroma_line_size = (chroma_size.width() as usize).wrapping_mul(component_size);
        for row in 0..chroma_size.height() {
            let source_offset = chroma_plane_offset
                .wrapping_add(source_pitch.wrapping_mul(chroma_offset.y.wrapping_add(row) as usize))
                .wrapping_add((chroma_offset.x as usize).wrapping_mul(2).wrapping_mul(component_size));
            // SAFETY: The locked buffer holds the visible part of every line of the chroma plane.
            let source = unsafe { scanline_zero.add(source_offset) };
            let u_destination_offset = u_plane_offset.wrapping_add((row as usize).wrapping_mul(chroma_line_size));
            let v_destination_offset = v_plane_offset.wrapping_add((row as usize).wrapping_mul(chroma_line_size));
            assert!(u_destination_offset.wrapping_add(chroma_line_size) <= u_plane_offset.wrapping_add(layout.u_size));
            assert!(v_destination_offset.wrapping_add(chroma_line_size) <= v_plane_offset.wrapping_add(layout.v_size));
            for column in 0..chroma_size.width() as usize {
                let column_offset = column.wrapping_mul(component_size);
                // SAFETY: The asserts above bound the column within the source line and both destination lines.
                unsafe {
                    copy_sample(
                        source.add(column.wrapping_mul(2).wrapping_mul(component_size)),
                        destination.add(u_destination_offset.wrapping_add(column_offset)),
                        component_size,
                        sample_shift,
                    );
                    copy_sample(
                        source.add(column.wrapping_mul(2).wrapping_add(1).wrapping_mul(component_size)),
                        destination.add(v_destination_offset.wrapping_add(column_offset)),
                        component_size,
                        sample_shift,
                    );
                }
            }
        }

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(&output.high_dynamic_range_metadata);
        Ok(Arc::new(VideoFrame::new(
            output.timestamp,
            output.duration,
            format.aperture_size,
            format.bit_depth,
            subsampling,
            color_metadata,
            acquired_slot.into_storage(),
            None,
        )))
    }

    fn share_output_texture(
        &mut self,
        output: &DecodedOutput,
        container_color_metadata: &ColorMetadata,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let format = &output.format;
        // A consumer samples a surface from its top-left corner, out to the frame's size.
        if format.aperture_offset != Point::default() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Media Foundation output with an offset aperture cannot be shown from its texture",
            ));
        }

        let Some(texture_buffer) = texture_buffer_of(&output.sample) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Media Foundation decoded into memory rather than into a texture",
            ));
        };
        let mut texture: *mut c_void = std::ptr::null_mut();
        // SAFETY: `texture_buffer` holds a reference, and the call writes a reference to the interface it is asked for.
        let found = unsafe { texture_buffer.GetResource(&ID3D12Resource::IID, &raw mut texture) };
        if found.is_err() || texture.is_null() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Media Foundation decoded into a texture that is not a Direct3D 12 resource",
            ));
        }
        // SAFETY: The call wrote a reference to the interface, which this takes.
        let texture = unsafe { ID3D12Resource::from_raw(texture) };
        // SAFETY: `texture_buffer` holds a reference to the buffer.
        if unsafe { texture_buffer.GetSubresourceIndex() } != Ok(0) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Media Foundation decoded into a texture array, which cannot be shared",
            ));
        }

        let surface = self
            .transform
            .surface_cache
            .surface_for(texture.as_raw() as usize as u64, || {
                let Some(device) = D3D12VideoDevice::the() else {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::NotImplemented,
                        "Could not share a decoded texture: The process has no Direct3D 12 device",
                    ));
                };
                let surface = match device.share_texture(&texture) {
                    Ok(surface) => surface,
                    Err(error) => {
                        device.end_process_if_removed();
                        return Err(DecoderError::format(
                            DecoderErrorCategory::NotImplemented,
                            format_args!("Could not share a decoded texture: {error}"),
                        ));
                    }
                };
                self.transform.textures_in_surface_cache.push(CachedTexture {
                    _texture: texture.clone(),
                });
                Ok(Arc::new(surface))
            })?;

        let Some(storage) = self.surface_budget.as_ref().and_then(|surface_budget| {
            surface_budget.try_hold(
                surface,
                Arc::new(DecodedSampleContents {
                    _sample: output.sample.clone(),
                }),
            )
        }) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video surface the decoder may hand out is held elsewhere",
            ));
        };

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(&output.high_dynamic_range_metadata);
        Ok(Arc::new(VideoFrame::new(
            output.timestamp,
            output.duration,
            format.aperture_size,
            format.bit_depth,
            Subsampling::yuv420(),
            color_metadata,
            storage,
            None,
        )))
    }

    fn flush_transform(&mut self) {
        if let Some(transform) = &self.transform.transform {
            // SAFETY: `transform` holds a reference to the transform, and the message takes no parameter.
            let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        }
        // The transform may replace its textures after a flush, and the old ones are not decoded into again.
        self.transform.surface_cache.clear();
        self.transform.textures_in_surface_cache.clear();
        self.next_input_is_discontinuous = true;
    }

    fn discard_frames_once_decoded(&mut self) {
        let discarded = self.completion_queue.discard_all();
        if self.surface_budget.is_none() {
            return;
        }

        let ready_event = self
            .transform
            .decoder_thread_ready_event
            .as_ref()
            .map_or(HANDLE::default(), |event| event.0);
        self.completion_queue.wait_until_decodes_in_progress_are_fewer_than(1);
        for output in &discarded {
            let _ = wait_until_decoded(&output.sample, ready_event);
        }
        if self.transform.output_stream_info.is_none() {
            return;
        }

        let transform = self.transform.created_transform();
        // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) };
        // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
        loop {
            let processed_output = process_output(
                self.transform.created_transform(),
                self.transform.output_stream_info.as_ref(),
            );
            let Ok(output) = processed_output else {
                return;
            };
            match output {
                ProcessedOutput::NeedsMoreInput => return,
                ProcessedOutput::OutputTypeNeeded => {
                    if self.negotiate_output_format().is_err() {
                        return;
                    }
                    continue;
                }
                ProcessedOutput::Sample(sample) => {
                    let _ = wait_until_decoded(&sample, ready_event);
                }
            }
        }
    }

    fn finish_draining_before_pending_input(&mut self) {
        self.completion_queue.wait_until_decodes_in_progress_are_fewer_than(1);
        self.flush_transform();
        let pending_input = self.transform.pending_input.as_ref().unwrap();
        // SAFETY: `pending_input` holds a reference to the sample, and the key is a constant.
        let _ = unsafe { pending_input.SetUINT32(&MFSampleExtension_Discontinuity, TRUE.0 as u32) };
        self.next_input_is_discontinuous = false;
        self.transform.pending_input_awaits_drain = false;
    }
}

impl Drop for WindowsMediaFoundationVideoDecoder {
    fn drop(&mut self) {
        self.completion_queue.stop();
        self.discard_frames_once_decoded();

        if self.transform.output_stream_info.is_some() {
            // SAFETY: `self.transform` holds a reference to the transform, and the message takes no parameter.
            let _ = unsafe {
                self.transform
                    .created_transform()
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0)
            };
        }
        self.frame_pool.shed_storage();
    }
}

impl VideoDecoder for WindowsMediaFoundationVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        if let Some(surface_budget) = &self.surface_budget {
            surface_budget.set_storage_freed_callback(callback);
        } else {
            self.frame_pool.set_slot_freed_callback(callback);
        }
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.completion_queue.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.completion_queue.has_any_decode_in_progress()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        let analyzed_frame = self.bitstream_analysis.analyze(coded_frame)?;
        self.receive_analyzed_coded_data(coded_frame, &analyzed_frame.bitstream_metadata, intent)
    }

    fn receive_analyzed_coded_data(
        &mut self,
        coded_frame: &CodedFrame,
        bitstream_metadata: &VideoBitstreamMetadata,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        if self.draining {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "Media Foundation decoder has been drained",
            ));
        }
        assert!(self.transform.pending_input.is_none());

        if let Some(configuration) = coded_frame.new_codec_configuration() {
            self.apply_codec_configuration(configuration)?;
        }

        let converted_access_unit;
        let mut access_unit = coded_frame.data();
        if let NALUnitFraming::LengthPrefixed(nal_unit_length_size) = self.nal_unit_framing {
            converted_access_unit = match self.annex_b_access_unit_for(coded_frame, nal_unit_length_size) {
                Ok(converted_access_unit) => converted_access_unit,
                Err(error) => return self.completion_queue.record_failure_if_corrupted(error),
            };
            access_unit = &converted_access_unit;
        }
        // In software, a frame whose headers cannot all be read still goes to the transform.
        let format_tracking = self.format_tracker.apply_coded_frame(coded_frame);
        if self.surface_budget.is_some() {
            self.refuse_sizes_that_cannot_be_decoded_into_textures(&format_tracking)?;
        }
        if self.transform.transform.is_none() {
            let coded_size = self.format_tracker.picture_size().map(|size| size.to_type());
            let codec = *self.format_tracker.parsed_codec();
            self.set_up_transform(coded_size, &codec)?;
        }
        let high_dynamic_range_metadata = bitstream_metadata.high_dynamic_range_metadata;

        let changes_format =
            self.surface_budget.is_some() && coded_frame.is_keyframe() && matches!(format_tracking, Ok(true));
        let transform_holds_frames = !self.submitted_frames.is_empty();

        let sample = create_input_sample(
            access_unit,
            coded_frame.presentation_timestamp(),
            coded_frame.duration(),
        )?;
        let sample_time = sample_time_from_duration(coded_frame.presentation_timestamp());
        if coded_frame.is_keyframe() {
            // SAFETY: `sample` holds a reference to the sample, and the key is a constant.
            let _ = unsafe { sample.SetUINT32(&MFSampleExtension_CleanPoint, TRUE.0 as u32) };
        }
        if self.next_input_is_discontinuous {
            // SAFETY: `sample` holds a reference to the sample, and the key is a constant.
            let _ = unsafe { sample.SetUINT32(&MFSampleExtension_Discontinuity, TRUE.0 as u32) };
        }

        let submitted_frame = SubmittedFrame {
            sample_time,
            timestamp: coded_frame.presentation_timestamp(),
            duration: coded_frame.duration(),
            intent,
            high_dynamic_range_metadata,
        };
        let mut insertion_index = self.submitted_frames.len();
        while insertion_index > 0 && self.submitted_frames[insertion_index.wrapping_sub(1)].sample_time > sample_time {
            insertion_index = insertion_index.wrapping_sub(1);
        }
        libmedia_rust::decoder_try_alloc!(self.submitted_frames.try_reserve(1));
        self.submitted_frames.insert(insertion_index, submitted_frame);

        if self.surface_budget.is_some() {
            let maximum_frames_decoding = if changes_format { 1 } else { MAXIMUM_FRAMES_DECODING };
            self.completion_queue
                .wait_until_decodes_in_progress_are_fewer_than(maximum_frames_decoding);
        }

        self.transform.pending_input = Some(sample);
        if changes_format && transform_holds_frames {
            let transform = self.transform.created_transform();
            // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
            let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) };
            // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
            let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
            self.transform.pending_input_awaits_drain = true;
        }
        self.give_pending_input_to_transform()?;
        self.next_input_is_discontinuous = false;

        // Frames start completing as soon as the transform hands them out.
        self.collect_available_outputs()
    }

    fn signal_end_of_stream(&mut self) {
        // Input is only left pending while outputs wait, and those are taken before the caller can run out of input.
        assert!(self.transform.pending_input.is_none());
        self.draining = true;
        let Some(transform) = &self.transform.transform else {
            self.drained = true;
            self.completion_queue.enqueue_end_of_stream();
            return;
        };
        // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) };
        // SAFETY: `transform` holds a reference to the transform, and the messages take no parameter.
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };

        if let Err(error) = self.collect_available_outputs() {
            self.completion_queue.record_failure(error);
        }
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        _target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        self.collect_available_outputs()?;
        if self.transform.pending_input.is_some() {
            self.give_pending_input_to_transform()?;
            self.collect_available_outputs()?;
        }

        // Frames still being completed wake the caller when they come out, unless nothing else can arrive to do so: while
        // it drains, and while input is pending, when the caller is handed frames rather than asked for more input.
        let wait_for_completion = self.draining || self.transform.pending_input.is_some();
        let output = self.completion_queue.take_completed(wait_for_completion)?;

        // Only this thread takes outputs or flushes, so a frame that cannot go out yet can go back to the front.
        let frame = if self.surface_budget.is_some() {
            self.share_output_texture(&output, container_color_metadata)
        } else {
            self.copy_output_into_frame_pool(&output, container_color_metadata)
        };
        if frame
            .as_ref()
            .is_err_and(|error| error.category() == DecoderErrorCategory::TryAgain)
        {
            self.completion_queue.return_to_front(output);
        }
        frame
    }

    fn flush(&mut self) {
        self.bitstream_analysis.forget_stream();
        self.discard_frames_once_decoded();
        self.flush_transform();
        self.transform.pending_input = None;
        self.transform.pending_input_awaits_drain = false;
        self.submitted_frames.clear();
        self.draining = false;
        self.drained = false;
        self.output_failure_was_reported = false;
    }

    fn name(&self) -> String {
        if self.surface_budget.is_some() {
            return "Media Foundation (Direct3D 12)".to_string();
        }
        "Media Foundation".to_string()
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
