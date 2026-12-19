/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ready_outputs::ReadyOutputs;
use crate::video_bitstream_analysis::VideoBitstreamAnalysis;
use crate::video_surface_budget::{VideoSurfaceBudget, VideoSurfaceContents};
use crate::video_toolbox::frameworks::*;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, normalize_parsed_codec_for_support_keying};
use libmedia_rust::codecs::nal_unit::{NALUnitFraming, write_length_prefixed_frame_from_annex_b};
use libmedia_rust::codecs::stream_format_tracker::{
    AV1StreamFormatTracker, H264StreamFormatTracker, H265StreamFormatTracker, StreamFormatTracker,
    StreamFormatTrackerImplementation, VP9StreamFormatTracker,
};
use libmedia_rust::codecs::{av1, h264, h265, vp9};
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, MatrixCoefficients, VideoFullRangeFlag, color_primaries_from_code_point,
    matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::{AlphaType, IntSize, Size};
use libmedia_rust::limits::video_frame_exceeds_limits;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::{
    DecodeCompletedCallback, DecodeCompletion, DecodeIntent, StorageFreedCallback, VideoDecoder,
};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_surface::{
    IOSurfaceHandle, VideoSurface, video_surface_pixel_format, video_surface_pixel_formats_holding,
};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock};

// What a session's output callback is given, which lives until the session has handed back every frame.
struct SessionCallbackContext {
    decoder: Arc<SharedState>,
    cicp: CodingIndependentCodePoints,
}

struct Session {
    session: VTDecompressionSessionRef,
    format_description: CfRetained,
    // The output callback's context. Session's drop waits for the callback's last call, so this outlives every call.
    _callback_context: Box<SessionCallbackContext>,
}

// SAFETY: A decompression session may be used from any thread, and only the decoder's caller reaches this one.
unsafe impl Send for Session {}

unsafe extern "C" fn invalidate_and_release_session(drained_session: *mut c_void) {
    // SAFETY: The context is the session that Session's drop handed over, which nothing else reaches anymore.
    unsafe {
        VTDecompressionSessionInvalidate(drained_session);
        CFRelease(drained_session);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.session.is_null() {
            // SAFETY: This owns the session until it hands it over below, and returns once every frame is handed back.
            unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.session) };
            let drained_session = self.session;
            // SAFETY: The session is handed over to the queue, which invalidates and releases it once.
            unsafe {
                dispatch_async_f(
                    dispatch_get_global_queue(QOS_CLASS_UTILITY, 0),
                    drained_session,
                    invalidate_and_release_session,
                );
            }
        }
    }
}

// A CoreFoundation object of which this holds one reference.
struct RetainedRef(CFTypeRef);

// SAFETY: CoreFoundation objects may be retained and released from any thread.
unsafe impl Send for RetainedRef {}
// SAFETY: As above, and the reference is never written through.
unsafe impl Sync for RetainedRef {}

impl RetainedRef {
    fn null() -> Self {
        Self(std::ptr::null())
    }

    // The object must be null, or live with a reference that the caller hands over.
    unsafe fn adopt(object: CFTypeRef) -> Self {
        Self(object)
    }

    fn reference(&self) -> CFTypeRef {
        self.0
    }

    fn out(&mut self) -> *mut CFTypeRef {
        &raw mut self.0
    }
}

impl Clone for RetainedRef {
    fn clone(&self) -> Self {
        if !self.0.is_null() {
            // SAFETY: This holds one reference to the object, which only Drop releases.
            unsafe { CFRetain(self.0) };
        }
        Self(self.0)
    }
}

impl Drop for RetainedRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: This gives up the reference it holds.
            unsafe { CFRelease(self.0) };
        }
    }
}

// The media engine recycles a pixel buffer once nothing retains it, so retaining it is what keeps its surface's
// pixels in place while they are shown.
struct PixelBufferContents {
    pixel_buffer: CVPixelBufferRef,
}

// SAFETY: Pixel buffers may be retained and released from any thread.
unsafe impl Send for PixelBufferContents {}
// SAFETY: As above, and the buffer is never written through.
unsafe impl Sync for PixelBufferContents {}

impl PixelBufferContents {
    // The pixel buffer must be live.
    unsafe fn new(pixel_buffer: CVPixelBufferRef) -> Self {
        // SAFETY: The caller passes a live pixel buffer.
        Self {
            pixel_buffer: unsafe { CVPixelBufferRetain(pixel_buffer) },
        }
    }
}

impl Drop for PixelBufferContents {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { CVPixelBufferRelease(self.pixel_buffer) };
    }
}

// How many frames the media engine may be decoding before it has to hand one back.
const MAXIMUM_FRAMES_IN_FLIGHT: usize = 4;

fn cm_time_from_duration(duration: Duration) -> CMTime {
    // SAFETY: The function only takes the values.
    unsafe { CMTimeMake(duration.to_nanoseconds(), 1_000_000_000) }
}

fn codec_type_from_codec_id(codec_id: CodecID) -> CMVideoCodecType {
    match codec_id {
        CodecID::VP9 => CM_VIDEO_CODEC_TYPE_VP9,
        CodecID::AV1 => CM_VIDEO_CODEC_TYPE_AV1,
        CodecID::H264 => CM_VIDEO_CODEC_TYPE_H264,
        CodecID::H265 => CM_VIDEO_CODEC_TYPE_HEVC,
        _ => 0,
    }
}

// How a stream's format is described to VideoToolbox, which is both what a session is created against and what a
// change in the stream is recognised by.
struct DecoderFormat {
    description: CfRetained,
    destination_attributes: RetainedRef,
    cicp: CodingIndependentCodePoints,
    reorder_frame_count: u8,
    // Set where VideoToolbox has no software decoder for the format, or has one that accepts the format but then fails
    // every frame of it.
    requires_hardware_decoder: bool,
}

fn boolean_value(value: &CfRetained) -> Option<bool> {
    // SAFETY: `value` holds a reference to the object.
    if unsafe { CFGetTypeID(value.as_ptr()) != CFBooleanGetTypeID() } {
        return None;
    }
    // SAFETY: The value is a CFBoolean.
    Some(unsafe { CFBooleanGetValue(value.as_ptr()) } != 0)
}

// The parameter sets of H.264 and H.265 describe the stream's colours in their video usability information, which the
// format description made from them carries as extensions.
fn cicp_of_format_description(description: &CfRetained) -> CodingIndependentCodePoints {
    let string_extension = |key: CFStringRef| -> CFStringRef {
        // SAFETY: `description` holds a reference to the description, and the key is a constant string.
        let value = unsafe { CMFormatDescriptionGetExtension(description.as_ptr(), key) };
        // SAFETY: The value is null or an extension that the description owns.
        if value.is_null() || unsafe { CFGetTypeID(value) != CFStringGetTypeID() } {
            return std::ptr::null();
        }
        value
    };
    let mut full_range_flag = VideoFullRangeFlag::Unspecified;
    // SAFETY: `description` holds a reference to the description, which owns the extension. The key is constant.
    let full_range_video = unsafe {
        CfRetained::retain(CMFormatDescriptionGetExtension(
            description.as_ptr(),
            kCMFormatDescriptionExtension_FullRangeVideo,
        ))
    };
    if let Some(value) = full_range_video.as_ref().and_then(boolean_value) {
        full_range_flag = if value {
            VideoFullRangeFlag::Full
        } else {
            VideoFullRangeFlag::Studio
        };
    }
    // SAFETY: The extensions are null or strings, and the keys are constant strings.
    unsafe {
        CodingIndependentCodePoints::new(
            color_primaries_from_code_point(CVColorPrimariesGetIntegerCodePointForString(string_extension(
                kCMFormatDescriptionExtension_ColorPrimaries,
            )) as u64),
            transfer_characteristics_from_code_point(CVTransferFunctionGetIntegerCodePointForString(string_extension(
                kCMFormatDescriptionExtension_TransferFunction,
            )) as u64),
            matrix_coefficients_from_code_point(CVYCbCrMatrixGetIntegerCodePointForString(string_extension(
                kCMFormatDescriptionExtension_YCbCrMatrix,
            )) as u64),
            full_range_flag,
        )
    }
}

// H.264 and H.265 number their chroma formats alike.
fn subsampling_of_chroma_format(chroma_format_idc: u8) -> Subsampling {
    match chroma_format_idc {
        2 => Subsampling::yuv422(),
        3 => Subsampling::yuv444(),
        _ => Subsampling::yuv420(),
    }
}

// A format description cannot express an identity matrix, so the colour description of the sequence parameter set is
// taken over it.
fn cicp_of_parameter_sets(
    description: &CfRetained,
    sequence_cicp: CodingIndependentCodePoints,
) -> CodingIndependentCodePoints {
    let mut cicp = cicp_of_format_description(description);
    cicp.adopt_specified_values(sequence_cicp);
    cicp
}

fn format_description_contains_alpha(description: &CfRetained) -> bool {
    // SAFETY: `description` holds a reference to the description, which owns the extension. The key is constant.
    let contains_alpha = unsafe {
        CfRetained::retain(CMFormatDescriptionGetExtension(
            description.as_ptr(),
            kCMFormatDescriptionExtension_ContainsAlphaChannel,
        ))
    };
    contains_alpha.as_ref().and_then(boolean_value) == Some(true)
}

fn new_mutable_dictionary(capacity: isize) -> RetainedRef {
    // SAFETY: The callbacks are CoreFoundation's, and the answer is a new dictionary that the caller owns.
    unsafe {
        RetainedRef::adopt(CFDictionaryCreateMutable(
            std::ptr::null(),
            capacity,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))
    }
}

// The dictionary must be mutable, and the key and value must be live.
unsafe fn set_dictionary_value(dictionary: &RetainedRef, key: CFTypeRef, value: CFTypeRef) {
    // SAFETY: `dictionary` holds a reference, and the caller guarantees mutability and a live key and value.
    unsafe { CFDictionarySetValue(dictionary.reference().cast_mut(), key, value) };
}

// Left to choose for itself, a decoder hands back layouts that pack samples across element boundaries, which nothing
// downstream can sample or read. Asking for the documented biplanar formats keeps the output to one sample per
// component, in whichever range the stream is in.
// An RGB picture comes back with green, blue and red in place of luma and chroma. The decoder converts between ranges
// as if they were luma and chroma, so they are only asked for in the range the stream is in.
fn destination_attributes(
    bit_depth: u8,
    subsampling: Subsampling,
    cicp: &CodingIndependentCodePoints,
    has_alpha: bool,
) -> RetainedRef {
    let mut formats = video_surface_pixel_formats_holding(bit_depth, subsampling, has_alpha);
    if formats.is_empty() && has_alpha {
        formats = video_surface_pixel_formats_holding(bit_depth, subsampling, false);
    }
    if formats.is_empty() {
        formats = video_surface_pixel_formats_holding(bit_depth, Subsampling::yuv420(), false);
    } else if cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling == Subsampling::yuv444() {
        let mut range = VideoFullRangeFlag::Full;
        if cicp.video_full_range_flag() == VideoFullRangeFlag::Studio {
            range = VideoFullRangeFlag::Studio;
        }
        formats.retain(|format| format.range == range);
    }

    // SAFETY: The callbacks are CoreFoundation's, and the answer is a new array that the caller owns.
    let pixel_format_numbers = unsafe {
        RetainedRef::adopt(CFArrayCreateMutable(
            std::ptr::null(),
            formats.len() as isize,
            &raw const kCFTypeArrayCallBacks,
        ))
    };
    for format in &formats {
        // SAFETY: The value is a 32-bit integer, and the answer is a new number that the caller owns.
        let number = unsafe {
            RetainedRef::adopt(CFNumberCreate(
                std::ptr::null(),
                CF_NUMBER_SINT32_TYPE,
                (&raw const format.pixel_format).cast(),
            ))
        };
        // SAFETY: The array is a live mutable array, and it retains the number.
        unsafe { CFArrayAppendValue(pixel_format_numbers.reference().cast_mut(), number.reference()) };
    }

    let attributes = new_mutable_dictionary(2);
    // SAFETY: The dictionary is mutable, the key is a constant string, and `pixel_format_numbers` holds the value.
    unsafe {
        set_dictionary_value(
            &attributes,
            kCVPixelBufferPixelFormatTypeKey,
            pixel_format_numbers.reference(),
        );
    }

    let io_surface_properties = new_mutable_dictionary(0);
    // SAFETY: The dictionary is mutable, the key is a constant string, and `io_surface_properties` holds the value.
    unsafe {
        set_dictionary_value(
            &attributes,
            kCVPixelBufferIOSurfacePropertiesKey,
            io_surface_properties.reference(),
        );
    }
    attributes
}

// The software H.264 decoder accepts a session for any profile, but fails every frame of a stream outside 8-bit 4:2:0 at
// High profile or below. Nothing short of decoding a frame reveals this.
fn software_decoder_can_decode(sequence_parameter_set: &h264::SequenceParameterSet) -> bool {
    let high_profile_idc: u8 = 100;
    let chroma_format_420: u8 = 1;
    sequence_parameter_set.profile_idc <= high_profile_idc
        && sequence_parameter_set.chroma_format_idc == chroma_format_420
        && sequence_parameter_set.bit_depth_luma == 8
}

fn is_running_in_virtual_machine() -> bool {
    static RUNNING_IN_VIRTUAL_MACHINE: OnceLock<bool> = OnceLock::new();
    *RUNNING_IN_VIRTUAL_MACHINE.get_or_init(|| {
        let mut hypervisor_present: i32 = 0;
        let mut size = size_of::<i32>();
        // SAFETY: The name is a C string, and the value is written to a buffer of the size given.
        if unsafe {
            sysctlbyname(
                c"kern.hv_vmm_present".as_ptr(),
                (&raw mut hypervisor_present).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return false;
        }
        hypervisor_present != 0
    })
}

fn create_decompression_session(
    codec_id: CodecID,
    format: &DecoderFormat,
    callback: Option<&VTDecompressionOutputCallbackRecord>,
) -> DecoderErrorOr<VTDecompressionSessionRef> {
    // A virtual machine's hardware decoding goes through paravirtualization, which leaks a connection per process.
    let hardware_is_usable = !is_running_in_virtual_machine();
    if format.requires_hardware_decoder && !hardware_is_usable {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "VideoToolbox has no decoder for this format",
        ));
    }

    // SAFETY: `format.description` holds a reference to the description.
    let dimensions = unsafe { CMVideoFormatDescriptionGetDimensions(format.description.as_ptr()) };
    if dimensions.width < 1
        || dimensions.height < 1
        || video_frame_exceeds_limits(dimensions.width as u64, dimensions.height as u64)
    {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "Video frame size is outside the supported limits",
        ));
    }

    // SAFETY: The function only takes the codec type.
    unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(codec_type_from_codec_id(codec_id)) };

    let specification = new_mutable_dictionary(1);
    // SAFETY: The dictionary is mutable, and the keys and values are constants.
    unsafe {
        if format.requires_hardware_decoder {
            set_dictionary_value(
                &specification,
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                kCFBooleanTrue,
            );
        } else {
            set_dictionary_value(
                &specification,
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
                if hardware_is_usable {
                    kCFBooleanTrue
                } else {
                    kCFBooleanFalse
                },
            );
        }
    }

    let mut session: VTDecompressionSessionRef = std::ptr::null_mut();
    let callback = callback.map_or(std::ptr::null(), |callback| &raw const *callback);
    // SAFETY: RetainedRefs hold the description and dictionaries, and the session is written if creation succeeds.
    if unsafe {
        VTDecompressionSessionCreate(
            std::ptr::null(),
            format.description.as_ptr(),
            specification.reference(),
            format.destination_attributes.reference(),
            callback,
            &raw mut session,
        )
    } != NO_ERR
    {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "VideoToolbox has no decoder for this format",
        ));
    }
    Ok(session)
}

unsafe fn session_uses_hardware_decoder(session: VTDecompressionSessionRef) -> bool {
    let mut uses_hardware: CFTypeRef = std::ptr::null();
    // SAFETY: The caller holds the session, and the property is written as one reference.
    if unsafe {
        VTSessionCopyProperty(
            session,
            kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
            std::ptr::null(),
            (&raw mut uses_hardware).cast(),
        )
    } != NO_ERR
    {
        return false;
    }
    // SAFETY: The property is null or one reference that this takes.
    let Some(uses_hardware) = (unsafe { CfRetained::adopt(uses_hardware) }) else {
        return false;
    };
    boolean_value(&uses_hardware) == Some(true)
}

// What a stream has said about its format, tracked across the frames that say it.
struct FormatState {
    tracker: Box<StreamFormatTracker>,
    // Set while the tracked format may differ from the one the current session was built for.
    dirty: bool,
    // Whether the last frame's picture is a random access point, which the pictures following it are associated with.
    access_unit_is_random_access_point: bool,
    // Whether that random access point's leading pictures may reference pictures that precede it.
    access_unit_begins_open_gop: bool,
    // Whether the last frame's picture is such a leading picture.
    access_unit_is_open_gop_leading_picture: bool,
}

impl FormatState {
    fn new(mut tracker: Box<StreamFormatTracker>) -> Self {
        tracker.track_reference_frame_sizes();
        Self {
            tracker,
            dirty: true,
            access_unit_is_random_access_point: false,
            access_unit_begins_open_gop: false,
            access_unit_is_open_gop_leading_picture: false,
        }
    }

    // Takes whatever the frame says about the stream's format.
    fn apply_coded_frame(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        if self.tracker.apply_coded_frame(coded_frame)? {
            self.dirty = true;
        }
        match self.tracker.implementation() {
            StreamFormatTrackerImplementation::H265(tracker) => {
                let access_unit = tracker.access_unit();
                self.access_unit_is_random_access_point = access_unit.is_random_access_point;
                self.access_unit_begins_open_gop = access_unit.begins_open_gop;
                self.access_unit_is_open_gop_leading_picture = access_unit.is_open_gop_leading_picture;
            }
            StreamFormatTrackerImplementation::VP9(tracker) if tracker.frame_scales_references() => {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "The frame predicts from a reference frame of another size",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn nal_unit_framing(&self) -> Option<NALUnitFraming> {
        match self.tracker.implementation() {
            StreamFormatTrackerImplementation::H264(tracker) => Some(tracker.nal_unit_framing()),
            StreamFormatTrackerImplementation::H265(tracker) => Some(tracker.nal_unit_framing()),
            _ => None,
        }
    }

    fn decoder_format(&self) -> Option<DecoderFormat> {
        match self.tracker.implementation() {
            StreamFormatTrackerImplementation::H264(tracker) => h264_decoder_format(tracker),
            StreamFormatTrackerImplementation::H265(tracker) => h265_decoder_format(tracker),
            StreamFormatTrackerImplementation::VP9(tracker) => vp9_tracker_decoder_format(tracker),
            StreamFormatTrackerImplementation::AV1(tracker) => av1_tracker_decoder_format(tracker),
            _ => None,
        }
    }
}

// Frames in the format of Annex B are given to the session with four-byte lengths in place of their start codes.
fn nal_unit_length_size_of_samples(framing: NALUnitFraming) -> u8 {
    match framing {
        NALUnitFraming::LengthPrefixed(length_size) => length_size,
        NALUnitFraming::AnnexB => 4,
    }
}

fn h264_decoder_format(tracker: &H264StreamFormatTracker) -> Option<DecoderFormat> {
    // All retained definitions fit inline, so assembling the platform's arrays never allocates.
    let mut set_pointers: Vec<*const u8> = Vec::with_capacity(288);
    let mut set_sizes: Vec<usize> = Vec::with_capacity(288);
    let mut reorder_frame_count: u8 = 0;
    let mut bit_depth: u8 = 8;
    // Only one sequence parameter set can describe the layout that frames are asked for in, so the first one does.
    let mut subsampling: Option<Subsampling> = None;
    let mut sequence_cicp = CodingIndependentCodePoints::default();
    let mut requires_hardware_decoder = false;
    let parameter_sets = tracker.parameter_sets();
    for set in parameter_sets.sequence_parameter_sets() {
        set_pointers.push(set.nal_unit.as_ptr());
        set_sizes.push(set.nal_unit.len());
        // Bound every SPS a slice could select, without parsing slice headers to track activation.
        reorder_frame_count = reorder_frame_count.max(set.parameters.max_num_reorder_frames);
        bit_depth = bit_depth.max(set.parameters.bit_depth_luma);
        requires_hardware_decoder |= !software_decoder_can_decode(&set.parameters);
        if subsampling.is_none() {
            subsampling = Some(subsampling_of_chroma_format(set.parameters.chroma_format_idc));
            sequence_cicp = set.parameters.cicp;
        }
    }
    if set_pointers.is_empty() {
        return None;
    }
    let sequence_count = set_pointers.len();
    for set in parameter_sets.picture_parameter_sets() {
        // A PPS may arrive before the SPS it references. Retain it until that SPS is available.
        if parameter_sets
            .sequence_parameter_set(set.parameters.seq_parameter_set_id)
            .is_none()
        {
            continue;
        }
        set_pointers.push(set.nal_unit.as_ptr());
        set_sizes.push(set.nal_unit.len());
    }
    if set_pointers.len() == sequence_count {
        return None;
    }

    let mut description: CMVideoFormatDescriptionRef = std::ptr::null();
    // SAFETY: `tracker` keeps the borrowed sets alive, and the description is written if creation succeeds.
    if unsafe {
        CMVideoFormatDescriptionCreateFromH264ParameterSets(
            std::ptr::null(),
            set_pointers.len(),
            set_pointers.as_ptr(),
            set_sizes.as_ptr(),
            i32::from(nal_unit_length_size_of_samples(tracker.nal_unit_framing())),
            &raw mut description,
        )
    } != NO_ERR
    {
        return None;
    }

    // SAFETY: The description is new, and this takes its reference.
    let description = unsafe { CfRetained::adopt(description) }?;
    let cicp = cicp_of_parameter_sets(&description, sequence_cicp);
    Some(DecoderFormat {
        description,
        destination_attributes: destination_attributes(bit_depth, subsampling.unwrap(), &cicp, false),
        cicp,
        reorder_frame_count,
        requires_hardware_decoder,
    })
}

fn h265_decoder_format(tracker: &H265StreamFormatTracker) -> Option<DecoderFormat> {
    // All retained definitions fit inline, so assembling the platform's arrays never allocates.
    let mut set_pointers: Vec<*const u8> = Vec::with_capacity(96);
    let mut set_sizes: Vec<usize> = Vec::with_capacity(96);
    let mut append = |nal_unit: &[u8]| {
        set_pointers.push(nal_unit.as_ptr());
        set_sizes.push(nal_unit.len());
    };

    // A set is only usable once everything it names has arrived. The platform requires at least one of each type,
    // and takes them in this order.
    let mut reorder_frame_count: u8 = 0;
    let mut bit_depth: u8 = 8;
    // Only one sequence parameter set can describe the layout that frames are asked for in, so the first one does.
    let mut subsampling: Option<Subsampling> = None;
    let mut sequence_cicp = CodingIndependentCodePoints::default();
    let parameter_sets = tracker.parameter_sets();
    let mut set_count: usize = 0;
    for set in parameter_sets.video_parameter_sets() {
        let mut is_referenced = false;
        for sequence_set in parameter_sets.sequence_parameter_sets() {
            is_referenced |=
                sequence_set.parameters.sps_video_parameter_set_id == set.parameters.vps_video_parameter_set_id;
        }
        if is_referenced {
            append(&set.nal_unit);
            set_count = set_count.wrapping_add(1);
        }
    }
    if set_count == 0 {
        return None;
    }

    let video_count = set_count;
    for set in parameter_sets.sequence_parameter_sets() {
        if parameter_sets
            .video_parameter_set(set.parameters.sps_video_parameter_set_id)
            .is_none()
        {
            continue;
        }
        append(&set.nal_unit);
        set_count = set_count.wrapping_add(1);
        // Bound every sequence set a slice could select, without parsing slice headers to track activation.
        reorder_frame_count = reorder_frame_count.max(set.parameters.sps_max_num_reorder_pics);
        bit_depth = bit_depth.max(set.parameters.bit_depth_luma);
        if subsampling.is_none() {
            subsampling = Some(subsampling_of_chroma_format(set.parameters.chroma_format_idc));
            sequence_cicp = set.parameters.cicp;
        }
    }
    if set_count == video_count {
        return None;
    }

    let sequence_count = set_count;
    for set in parameter_sets.picture_parameter_sets() {
        // A picture set may arrive before the sequence set it names, which in turn needs its own video set.
        let sequence_set = parameter_sets.sequence_parameter_set(set.parameters.pps_seq_parameter_set_id);
        let Some(sequence_set) = sequence_set else {
            continue;
        };
        if parameter_sets
            .video_parameter_set(sequence_set.parameters.sps_video_parameter_set_id)
            .is_none()
        {
            continue;
        }
        append(&set.nal_unit);
        set_count = set_count.wrapping_add(1);
    }
    if set_count == sequence_count {
        return None;
    }

    for set in parameter_sets.enhancement_layer_sets() {
        append(&set.nal_unit);
    }

    let mut description: CMVideoFormatDescriptionRef = std::ptr::null();
    // SAFETY: `tracker` keeps the borrowed sets alive, and the description is written if creation succeeds.
    if unsafe {
        CMVideoFormatDescriptionCreateFromHEVCParameterSets(
            std::ptr::null(),
            set_pointers.len(),
            set_pointers.as_ptr(),
            set_sizes.as_ptr(),
            i32::from(nal_unit_length_size_of_samples(tracker.nal_unit_framing())),
            std::ptr::null(),
            &raw mut description,
        )
    } != NO_ERR
    {
        return None;
    }

    // SAFETY: The description is new, and this takes its reference.
    let description = unsafe { CfRetained::adopt(description) }?;
    let cicp = cicp_of_parameter_sets(&description, sequence_cicp);
    let attributes = destination_attributes(
        bit_depth,
        subsampling.unwrap(),
        &cicp,
        format_description_contains_alpha(&description),
    );
    Some(DecoderFormat {
        description,
        destination_attributes: attributes,
        cicp,
        reorder_frame_count,
        requires_hardware_decoder: false,
    })
}

// The atoms of a format description's extensions, which hold a configuration box under its name.
fn extensions_with_configuration_atom(atom_name: &std::ffi::CStr, configuration: &[u8]) -> RetainedRef {
    // SAFETY: The bytes are copied, and the answer is new data that the caller owns.
    let configuration_data = unsafe {
        RetainedRef::adopt(CFDataCreate(
            std::ptr::null(),
            configuration.as_ptr(),
            configuration.len() as isize,
        ))
    };
    let atoms = new_mutable_dictionary(1);
    let atom_name = CfRetained::string(atom_name);
    // SAFETY: The dictionary is mutable, and `atom_name` and `configuration_data` hold the key and value.
    unsafe { set_dictionary_value(&atoms, atom_name.as_ptr(), configuration_data.reference()) };

    let extensions = new_mutable_dictionary(1);
    // SAFETY: The dictionary is mutable, the key is a constant string, and `atoms` holds the value.
    unsafe {
        set_dictionary_value(
            &extensions,
            kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
            atoms.reference(),
        );
    }
    extensions
}

fn vp9_decoder_format(header: &vp9::FrameHeader) -> Option<DecoderFormat> {
    // VP9 has no parameter set based constructor, so its format description carries the configuration box that a
    // container would, built from what the bitstream itself said. The box starts with its version and flags.
    let record = vp9::configuration_record(&header.parameters());
    let mut configuration_box = [0u8; 12];
    configuration_box[0] = 1;
    configuration_box[4..].copy_from_slice(&record);
    let extensions = extensions_with_configuration_atom(c"vpcC", &configuration_box);

    let mut description: CMVideoFormatDescriptionRef = std::ptr::null();
    // SAFETY: `extensions` holds a reference to the dictionary, and the description is written if creation succeeds.
    if unsafe {
        CMVideoFormatDescriptionCreate(
            std::ptr::null(),
            CM_VIDEO_CODEC_TYPE_VP9,
            header.size.width(),
            header.size.height(),
            extensions.reference(),
            &raw mut description,
        )
    } != NO_ERR
    {
        return None;
    }

    Some(DecoderFormat {
        // SAFETY: The description is new, and this takes its reference.
        description: unsafe { CfRetained::adopt(description) }?,
        destination_attributes: destination_attributes(
            header.bit_depth,
            Subsampling::yuv420(),
            &header.color_parameters.cicp,
            false,
        ),
        cicp: header.color_parameters.cicp,
        reorder_frame_count: 0,
        requires_hardware_decoder: true,
    })
}

fn vp9_tracker_decoder_format(tracker: &VP9StreamFormatTracker) -> Option<DecoderFormat> {
    let header = tracker.frame_header().as_ref()?;
    vp9_decoder_format(header)
}

fn av1_decoder_format(sequence_header: &av1::SequenceHeader) -> Option<DecoderFormat> {
    let parameters = &sequence_header.parameters;
    let configuration_record = av1::configuration_record(parameters);
    let extensions = extensions_with_configuration_atom(c"av1C", &configuration_record);

    let size = sequence_header.max_frame_size;
    let mut description: CMVideoFormatDescriptionRef = std::ptr::null();
    // SAFETY: `extensions` holds a reference to the dictionary, and the description is written if creation succeeds.
    if unsafe {
        CMVideoFormatDescriptionCreate(
            std::ptr::null(),
            CM_VIDEO_CODEC_TYPE_AV1,
            size.width(),
            size.height(),
            extensions.reference(),
            &raw mut description,
        )
    } != NO_ERR
    {
        return None;
    }

    Some(DecoderFormat {
        // SAFETY: The description is new, and this takes its reference.
        description: unsafe { CfRetained::adopt(description) }?,
        destination_attributes: destination_attributes(
            parameters.bit_depth,
            Subsampling::yuv420(),
            &parameters.optional_fields.cicp,
            false,
        ),
        cicp: parameters.optional_fields.cicp,
        reorder_frame_count: 0,
        requires_hardware_decoder: true,
    })
}

fn av1_tracker_decoder_format(tracker: &AV1StreamFormatTracker) -> Option<DecoderFormat> {
    let sequence_header = tracker.sequence_header().as_ref()?;
    av1_decoder_format(sequence_header)
}

fn create_format_state(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<FormatState> {
    match codec_id {
        CodecID::H264 | CodecID::H265 | CodecID::VP9 | CodecID::AV1 => {
            let tracker = StreamFormatTracker::create(&ParsedCodec::new(codec_id), codec_initialization_data)?;
            Ok(FormatState::new(tracker))
        }
        _ => Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("VideoToolbox has no decoder for codec {codec_id}"),
        )),
    }
}

fn decoder_format_for_parsed_codec(codec: &ParsedCodec) -> Option<DecoderFormat> {
    let generally_supported_size = IntSize::new(640, 480);

    match codec.codec_id() {
        CodecID::VP9 => {
            let parameters = codec.vp9_parameters()?;
            vp9_decoder_format(&vp9::FrameHeader {
                profile: parameters.profile,
                bit_depth: parameters.bit_depth,
                size: generally_supported_size,
                color_parameters: parameters.color_parameters,
            })
        }
        CodecID::AV1 => {
            let parameters = codec.av1_parameters()?;
            av1_decoder_format(&av1::SequenceHeader {
                parameters: *parameters,
                max_frame_size: generally_supported_size,
            })
        }
        CodecID::H264 => {
            let parameters = codec.h264_parameters()?;
            let profile = parameters.profile()?;
            let record = h264::representative_configuration_record_for_profile(profile);
            let state = create_format_state(CodecID::H264, record).ok()?;
            state.decoder_format()
        }
        CodecID::H265 => {
            let parameters = codec.h265_parameters()?;
            let profile = parameters.profile()?;
            let record = h265::representative_configuration_record_for_profile(profile);
            let state = create_format_state(CodecID::H265, record).ok()?;
            state.decoder_format()
        }
        _ => None,
    }
}

fn probe_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let format = decoder_format_for_parsed_codec(codec)?;

    let session = create_decompression_session(codec.codec_id(), &format, None).ok()?;

    // SAFETY: create_decompression_session() returned one reference to the session, which is given up below.
    let uses_hardware = format.requires_hardware_decoder || unsafe { session_uses_hardware_decoder(session) };
    // SAFETY: create_decompression_session() returned one reference to the session, which this gives up.
    unsafe {
        VTDecompressionSessionInvalidate(session);
        CFRelease(session);
    }
    Some(DecoderCapabilities {
        smooth: true,
        power_efficient: uses_hardware,
    })
}

struct DecodedOutput {
    // None for a frame that was decoded only for reference. It is queued among the frames that have pictures so that
    // what it declared takes effect where it lies in the order they come out in.
    surface: Option<Arc<VideoSurface>>,
    // Keeps the media engine from decoding over the surface, from the reorder window until the frame it goes out
    // in is released.
    contents: Option<VideoSurfaceContents>,
    timestamp: Duration,
    duration: Duration,
    size: IntSize,
    bit_depth: u8,
    subsampling: Subsampling,
    color_metadata: ColorMetadata,
    has_alpha: bool,
    declared_alpha_type: Option<AlphaType>,
    alpha_type_of_configuration: AlphaType,
}

// What a frame in the media engine was submitted with, which its output is given. The media engine hands the
// submission's ID back with the output.
struct InFlightFrame {
    submission_id: u64,
    timestamp: Duration,
    duration: Duration,
    high_dynamic_range_metadata: ColorMetadata,
    // What the frame's coded data said of how alpha relates to colour, if anything.
    declared_alpha_type: Option<AlphaType>,
    alpha_type_of_configuration: AlphaType,
}

struct OutputState {
    caller_is_waiting_for_output: bool,
    decode_completed_callback: Option<Arc<DecodeCompletedCallback>>,
    // In presentation order, until no frame decoded later can precede them.
    frames_held_for_reordering: VecDeque<DecodedOutput>,
    ready_outputs: ReadyOutputs<DecodedOutput>,
    in_flight_frames: Vec<InFlightFrame>,

    // What the last frame to declare an alpha type declared, among those that have come out or been retired.
    alpha_type_in_output_order: Option<AlphaType>,
    reorder_frame_count: u8,
    session_was_lost: bool,
}

// What the decoder shares with the media engine's threads, which hand outputs back from outside the decoder's caller.
struct SharedState {
    output_mutex: Mutex<OutputState>,
    output_arrived: Condvar,

    // Only the caller's thread submits, so a read followed by an increment cannot exceed the limit; the media
    // engine's threads only ever retire slots. Relaxed suffices because the modification order of a single
    // location is total, so a retiring frame always observes its own submission.
    frames_in_flight: AtomicUsize,
}

// Decodes on the platform's media engine, which allocates the surfaces it decodes into and hands them back rather
// than filling ones we provide.
pub struct VideoToolboxVideoDecoder {
    codec_id: CodecID,
    name: String,
    surface_budget: Arc<VideoSurfaceBudget>,
    format_state: FormatState,
    bitstream_analysis: VideoBitstreamAnalysis,
    session: Option<Session>,
    // Kept between frames so that converting each one from the format of Annex B reuses its storage.
    length_prefixed_frame: Vec<u8>,
    // ITU-T H.265 (07/2024), 8.1.3: the IRAP picture decoding starts at has NoRaslOutputFlag set, which gives the
    // RASL pictures associated with it PicOutputFlag equal to 0.
    awaiting_first_submitted_frame: bool,
    discarding_open_gop_leading_pictures: bool,
    awaiting_keyframe_for_new_session: bool,

    // The media engine decodes on its own threads, so outputs arrive from outside this decoder's caller.
    shared: Arc<SharedState>,

    next_submission_id: u64,
}

// The output callback of every session, which the media engine calls on its own threads.
unsafe extern "C" fn decompression_output_callback(
    session_reference: *mut c_void,
    frame_reference: *mut c_void,
    status: OSStatus,
    _: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    _: CMTime,
    _: CMTime,
) {
    crate::rust_panic::abort_on_panic(|| {
        // SAFETY: The reference is the session's callback context, which outlives every call of the callback.
        let session = unsafe { &*session_reference.cast::<SessionCallbackContext>() };
        // SAFETY: The image buffer is null or one that the media engine keeps alive during the call.
        unsafe {
            note_decode_completed(
                &session.decoder,
                &session.cicp,
                frame_reference as usize as u64,
                status,
                image_buffer,
            );
        }
    });
}

fn pop_ready_output_while_locked(state: &mut OutputState) -> DecodedOutput {
    let output = state.ready_outputs.pop_front().unwrap().unwrap();
    if let Some(declared_alpha_type) = output.declared_alpha_type {
        state.alpha_type_in_output_order = Some(declared_alpha_type);
    }
    output
}

fn retire_frames_without_pictures_while_locked(state: &mut OutputState) {
    while matches!(state.ready_outputs.front(), Some(Ok(output)) if output.surface.is_none()) {
        pop_ready_output_while_locked(state);
    }
}

fn release_frames_beyond_reorder_window_while_locked(state: &mut OutputState) {
    let mut frames_that_may_still_be_preceded = state.reorder_frame_count;
    if state.ready_outputs.reached_end_of_stream() {
        frames_that_may_still_be_preceded = 0;
    }
    while state.frames_held_for_reordering.len() > usize::from(frames_that_may_still_be_preceded) {
        let frame = state.frames_held_for_reordering.pop_front().unwrap();
        state.ready_outputs.push(frame);
    }
    retire_frames_without_pictures_while_locked(state);
}

fn set_reorder_frame_count_while_locked(state: &mut OutputState, reorder_frame_count: u8) {
    state.reorder_frame_count = reorder_frame_count;
    release_frames_beyond_reorder_window_while_locked(state);
}

// The image buffer must be null or live.
unsafe fn note_decode_completed(
    shared: &SharedState,
    cicp: &CodingIndependentCodePoints,
    submission_id: u64,
    status: OSStatus,
    image_buffer: CVImageBufferRef,
) {
    let mut completion = DecodeCompletion::ProducedNothing;
    let caller_needs_waking;
    let decode_completed_callback;
    {
        let mut state = shared.output_mutex.lock().unwrap();

        if let Some(frame) = take_in_flight_frame_while_locked(&mut state, submission_id) {
            let mut color_metadata = frame.high_dynamic_range_metadata;
            color_metadata.cicp = *cicp;
            if status != NO_ERR {
                note_decode_failure_while_locked(
                    &mut state,
                    status,
                    DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("VideoToolbox failed to decode a frame with status {status}"),
                    ),
                );
            } else if !image_buffer.is_null() {
                // SAFETY: The caller of this function guarantees a live image buffer when it is not null.
                unsafe { enqueue_decoded_output_while_locked(&mut state, &color_metadata, &frame, image_buffer) };
            }
            let frame_was_decoded_for_reference_only = status == NO_ERR && image_buffer.is_null();
            if frame_was_decoded_for_reference_only {
                insert_output_in_presentation_order_while_locked(
                    &mut state,
                    DecodedOutput {
                        surface: None,
                        contents: None,
                        timestamp: frame.timestamp,
                        duration: frame.duration,
                        size: IntSize::default(),
                        bit_depth: 0,
                        subsampling: Subsampling::default(),
                        color_metadata: ColorMetadata::default(),
                        has_alpha: false,
                        declared_alpha_type: frame.declared_alpha_type,
                        alpha_type_of_configuration: frame.alpha_type_of_configuration,
                    },
                );
            }
            if !frame_was_decoded_for_reference_only {
                completion = DecodeCompletion::ProducedOutput;
            }
        }

        note_frame_left_the_media_engine_while_locked(shared);
        let decodes_finished = shared.frames_in_flight.load(Ordering::Relaxed) == 0;
        caller_needs_waking =
            (completion == DecodeCompletion::ProducedOutput || decodes_finished) && !state.caller_is_waiting_for_output;
        decode_completed_callback = state.decode_completed_callback.clone();
    }

    if caller_needs_waking && let Some(decode_completed_callback) = decode_completed_callback {
        decode_completed_callback(completion);
    }
}

fn take_in_flight_frame_while_locked(state: &mut OutputState, submission_id: u64) -> Option<InFlightFrame> {
    let index = state
        .in_flight_frames
        .iter()
        .position(|frame| frame.submission_id == submission_id)?;
    Some(state.in_flight_frames.remove(index))
}

fn note_frame_left_the_media_engine_while_locked(shared: &SharedState) {
    let previous = shared.frames_in_flight.fetch_sub(1, Ordering::Relaxed);
    assert!(previous > 0);
    shared.output_arrived.notify_all();
}

fn status_means_session_was_lost(status: OSStatus) -> bool {
    status == VT_INVALID_SESSION_ERR || status == VT_VIDEO_DECODER_MALFUNCTION_ERR
}

fn note_decode_failure_while_locked(state: &mut OutputState, status: OSStatus, failure: DecoderError) {
    if status_means_session_was_lost(status) {
        state.session_was_lost = true;
    }
    state.ready_outputs.push_failure(failure);
}

fn insert_output_in_presentation_order_while_locked(state: &mut OutputState, output: DecodedOutput) {
    let held_frames = &mut state.frames_held_for_reordering;
    let mut insertion_index = held_frames.len();
    while insertion_index > 0 && held_frames[insertion_index.wrapping_sub(1)].timestamp > output.timestamp {
        insertion_index = insertion_index.wrapping_sub(1);
    }
    held_frames.insert(insertion_index, output);
    release_frames_beyond_reorder_window_while_locked(state);
}

// The image buffer must be live.
unsafe fn enqueue_decoded_output_while_locked(
    state: &mut OutputState,
    color_metadata: &ColorMetadata,
    frame: &InFlightFrame,
    image_buffer: CVImageBufferRef,
) {
    let pixel_buffer: CVPixelBufferRef = image_buffer;
    // SAFETY: The caller of this function guarantees that the pixel buffer is live.
    let io_surface = unsafe { CVPixelBufferGetIOSurface(pixel_buffer) };
    if io_surface.is_null() {
        return;
    }

    // SAFETY: The IOSurface is the pixel buffer's, which the caller guarantees is live, and the handle retains it.
    let Ok(surface) = VideoSurface::create(unsafe { IOSurfaceHandle::from_ref(io_surface) }) else {
        return;
    };

    // SAFETY: The caller of this function guarantees that the pixel buffer is live.
    let pixel_format = video_surface_pixel_format(unsafe { CVPixelBufferGetPixelFormatType(pixel_buffer) });
    let Some(pixel_format) = pixel_format else {
        return;
    };

    // SAFETY: The caller of this function guarantees that the pixel buffer is live.
    let contents: VideoSurfaceContents = Arc::new(unsafe { PixelBufferContents::new(pixel_buffer) });

    // SAFETY: The caller of this function guarantees that the pixel buffer is live.
    let (width, height) = unsafe {
        (
            CVPixelBufferGetWidth(pixel_buffer),
            CVPixelBufferGetHeight(pixel_buffer),
        )
    };
    let mut output = DecodedOutput {
        surface: Some(Arc::new(surface)),
        contents: Some(contents),
        timestamp: frame.timestamp,
        duration: frame.duration,
        size: IntSize::new(width as i32, height as i32),
        bit_depth: pixel_format.bit_depth,
        subsampling: pixel_format.subsampling,
        color_metadata: *color_metadata,
        has_alpha: pixel_format.has_alpha,
        declared_alpha_type: frame.declared_alpha_type,
        alpha_type_of_configuration: frame.alpha_type_of_configuration,
    };
    if pixel_format.has_alpha {
        output.color_metadata.cicp.set_video_full_range_flag(pixel_format.range);
    }
    insert_output_in_presentation_order_while_locked(state, output);
}

// Nothing decoded later can precede the covering frame.
fn ready_index_of_frame_covering_while_locked(state: &mut OutputState, target: Duration) -> Option<usize> {
    let covers_target = |output: &DecodedOutput| {
        output.surface.is_some() && output.timestamp <= target && target < output.timestamp + output.duration
    };
    for (index, output) in state.ready_outputs.iter().enumerate() {
        match output {
            // Frames held for reordering must not come out before a failure.
            Err(_) => return None,
            Ok(output) if covers_target(output) => return Some(index),
            Ok(_) => {}
        }
    }
    let held_index = state.frames_held_for_reordering.iter().position(covers_target)?;
    for _ in 0..=held_index {
        let frame = state.frames_held_for_reordering.pop_front().unwrap();
        state.ready_outputs.push(frame);
    }
    Some(state.ready_outputs.len().wrapping_sub(1))
}

// Building a session to answer this costs enough that the answer is worth keeping.
static CAPABILITIES_BY_FORMAT: LazyLock<Mutex<HashMap<ParsedCodec, Option<DecoderCapabilities>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

impl VideoToolboxVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if codec_type_from_codec_id(codec.codec_id()) == 0 {
            return None;
        }

        let support_key = normalize_parsed_codec_for_support_keying(codec);

        let mut capabilities_by_format = CAPABILITIES_BY_FORMAT.lock().unwrap();
        if let Some(cached_capabilities) = capabilities_by_format.get(&support_key) {
            return *cached_capabilities;
        }

        let capabilities = probe_decoder_capabilities(&support_key);
        capabilities_by_format.insert(support_key, capabilities);
        capabilities
    }

    pub fn try_create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(Self::try_create_decoder(codec_id, codec_initialization_data)?))
    }

    pub fn try_create_decoder(
        codec_id: CodecID,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<VideoToolboxVideoDecoder> {
        if codec_type_from_codec_id(codec_id) == 0 {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("VideoToolbox has no decoder for codec {codec_id}"),
            ));
        }

        let format_state = create_format_state(codec_id, codec_initialization_data)?;
        let bitstream_analysis = VideoBitstreamAnalysis::new(codec_id, codec_initialization_data, false)?;
        Ok(VideoToolboxVideoDecoder::new(
            codec_id,
            format_state,
            bitstream_analysis,
        ))
    }

    fn new(codec_id: CodecID, format_state: FormatState, bitstream_analysis: VideoBitstreamAnalysis) -> Self {
        Self {
            codec_id,
            name: format!("VideoToolbox {codec_id}"),
            surface_budget: VideoSurfaceBudget::new(),
            format_state,
            bitstream_analysis,
            session: None,
            length_prefixed_frame: Vec::new(),
            awaiting_first_submitted_frame: true,
            discarding_open_gop_leading_pictures: false,
            awaiting_keyframe_for_new_session: false,
            shared: Arc::new(SharedState {
                output_mutex: Mutex::new(OutputState {
                    caller_is_waiting_for_output: false,
                    decode_completed_callback: None,
                    frames_held_for_reordering: VecDeque::new(),
                    ready_outputs: ReadyOutputs::new(),
                    in_flight_frames: Vec::new(),
                    alpha_type_in_output_order: None,
                    reorder_frame_count: 0,
                    session_was_lost: false,
                }),
                output_arrived: Condvar::new(),
                frames_in_flight: AtomicUsize::new(0),
            }),
            next_submission_id: 0,
        }
    }

    fn lock_outputs(&self) -> MutexGuard<'_, OutputState> {
        self.shared.output_mutex.lock().unwrap()
    }

    fn ensure_session_for_frame(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        self.format_state.apply_coded_frame(coded_frame)?;
        if !self.format_state.dirty && self.session.is_some() {
            return Ok(());
        }

        let Some(format) = self.format_state.decoder_format() else {
            return Err(DecoderError::corrupted("The stream has not described a usable format"));
        };

        if let Some(session) = &self.session
            // SAFETY: `format.description` and `session.format_description` each hold a reference.
            && unsafe {
                CMFormatDescriptionEqual(format.description.as_ptr(), session.format_description.as_ptr())
            } != 0
        {
            self.format_state.dirty = false;
            set_reorder_frame_count_while_locked(&mut self.lock_outputs(), format.reorder_frame_count);
            return Ok(());
        }

        // Session teardown is deferred until after session creation, since we wait for in-flight frames in its
        // destructor. This allows the in-flight frames to be processed while the new session is being initialized.
        let old_session = self.session.take();

        let mut callback_context = Box::new(SessionCallbackContext {
            decoder: self.shared.clone(),
            cicp: format.cicp,
        });

        let callback = VTDecompressionOutputCallbackRecord {
            decompression_output_callback: Some(decompression_output_callback),
            decompression_output_reference: (&raw mut *callback_context).cast(),
        };
        let session = Session {
            session: create_decompression_session(self.codec_id, &format, Some(&callback))?,
            format_description: format.description.clone(),
            _callback_context: callback_context,
        };
        // SAFETY: `session` holds the session that create_decompression_session() returned.
        let kind = if unsafe { session_uses_hardware_decoder(session.session) } {
            "Hardware"
        } else {
            "Software"
        };
        self.name = format!("{kind} (VideoToolbox {})", self.codec_id);

        self.format_state.dirty = false;
        self.session = Some(session);
        drop(old_session);
        set_reorder_frame_count_while_locked(&mut self.lock_outputs(), format.reorder_frame_count);
        self.awaiting_first_submitted_frame = true;
        Ok(())
    }

    // Hands out the ready output at the index, dropping every output queued ahead of it.
    fn take_output_while_locked(
        &self,
        state: &mut OutputState,
        container_color_metadata: &ColorMetadata,
        ready_index: usize,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let output = state.ready_outputs.get(ready_index).unwrap().as_ref().unwrap();
        let Some(storage) = self
            .surface_budget
            .try_hold(output.surface.clone().unwrap(), output.contents.clone().unwrap())
        else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video surface the decoder may hand out is held elsewhere",
            ));
        };

        // Every output queued ahead of this one precedes it, whether or not it is handed out.
        let mut output = pop_ready_output_while_locked(state);
        for _ in 0..ready_index {
            output = pop_ready_output_while_locked(state);
        }

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(&output.color_metadata);
        let mut alpha_type = None;
        if output.has_alpha {
            alpha_type = Some(
                state
                    .alpha_type_in_output_order
                    .unwrap_or(output.alpha_type_of_configuration),
            );
        }
        retire_frames_without_pictures_while_locked(state);

        Ok(Arc::new(VideoFrame::new(
            output.timestamp,
            output.duration,
            Size::new(output.size.width() as u32, output.size.height() as u32),
            output.bit_depth,
            output.subsampling,
            color_metadata,
            storage,
            alpha_type,
        )))
    }
}

impl Drop for VideoToolboxVideoDecoder {
    fn drop(&mut self) {
        // Tearing down the session hands the media engine's remaining frames to the output callback, which touches
        // members that would otherwise already be gone by the time the session is destroyed.
        self.session = None;
    }
}

impl VideoDecoder for VideoToolboxVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.surface_budget.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.lock_outputs().decode_completed_callback = callback.map(Arc::new);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        let state = self.lock_outputs();
        if self.shared.frames_in_flight.load(Ordering::Relaxed) > 0 {
            return true;
        }
        // Output held back for reordering waits for more coded data, so only output that can be taken now counts.
        !state.ready_outputs.is_empty()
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
        if self.lock_outputs().ready_outputs.reached_end_of_stream() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "VideoToolbox has been drained",
            ));
        }

        if std::mem::take(&mut self.lock_outputs().session_was_lost) {
            self.session = None;
            self.awaiting_keyframe_for_new_session = true;
        }
        if self.awaiting_keyframe_for_new_session {
            if !coded_frame.is_keyframe() {
                self.lock_outputs().ready_outputs.push_failure(DecoderError::corrupted(
                    "VideoToolbox lost its session, which can only start over from a keyframe",
                ));
                return Ok(());
            }
            self.awaiting_keyframe_for_new_session = false;
        }

        self.ensure_session_for_frame(coded_frame)?;

        if self.format_state.access_unit_begins_open_gop {
            self.discarding_open_gop_leading_pictures = self.awaiting_first_submitted_frame;
        } else if self.format_state.access_unit_is_random_access_point {
            self.discarding_open_gop_leading_pictures = false;
        }
        if self.discarding_open_gop_leading_pictures && self.format_state.access_unit_is_open_gop_leading_picture {
            return Ok(());
        }

        let mut data = coded_frame.data();
        if self.format_state.nal_unit_framing() == Some(NALUnitFraming::AnnexB) {
            write_length_prefixed_frame_from_annex_b(data, &mut self.length_prefixed_frame);
            data = &self.length_prefixed_frame;
        }

        let mut block_was_released = false;
        unsafe extern "C" fn free_block(reference: *mut c_void, _: *mut c_void, _: usize) {
            // SAFETY: The reference is the flag that the block source was made with, which outlives the block buffer.
            unsafe { *reference.cast::<bool>() = true };
        }
        let block_source = CMBlockBufferCustomBlockSource {
            version: CM_BLOCK_BUFFER_CUSTOM_BLOCK_SOURCE_VERSION,
            allocate_block: None,
            free_block: Some(free_block),
            reference: (&raw mut block_was_released).cast(),
        };

        let status;
        let submission_id = self.next_submission_id;
        self.next_submission_id = self.next_submission_id.wrapping_add(1);
        {
            let session = self.session.as_ref().unwrap();
            let mut block_buffer = RetainedRef::null();
            // SAFETY: The block borrows the frame's data, and the assert below checks that it was released first.
            if unsafe {
                CMBlockBufferCreateWithMemoryBlock(
                    std::ptr::null(),
                    data.as_ptr().cast_mut().cast(),
                    data.len(),
                    std::ptr::null(),
                    &raw const block_source,
                    0,
                    data.len(),
                    0,
                    block_buffer.out().cast(),
                )
            } != NO_ERR
            {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Memory,
                    "Failed to allocate a VideoToolbox block buffer",
                ));
            }

            let timing = CMSampleTimingInfo {
                duration: cm_time_from_duration(coded_frame.duration()),
                presentation_time_stamp: cm_time_from_duration(coded_frame.presentation_timestamp()),
                decode_time_stamp: cm_time_from_duration(coded_frame.decode_timestamp()),
            };
            let sample_size = data.len();
            let mut sample_buffer = RetainedRef::null();
            // SAFETY: RetainedRefs hold the block buffer and description, and the timing and size outlive the call.
            if unsafe {
                CMSampleBufferCreate(
                    std::ptr::null(),
                    block_buffer.reference().cast_mut(),
                    1,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    session.format_description.as_ptr(),
                    1,
                    1,
                    &raw const timing,
                    1,
                    &raw const sample_size,
                    sample_buffer.out(),
                )
            } != NO_ERR
            {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Memory,
                    "Failed to assemble a VideoToolbox sample buffer",
                ));
            }

            let mut flags = VT_DECODE_FRAME_ENABLE_ASYNCHRONOUS_DECOMPRESSION;
            if intent == DecodeIntent::Reference {
                flags |= VT_DECODE_FRAME_DO_NOT_OUTPUT_FRAME;
            }

            // The media engine keeps decoding the frames a flush discarded until it hands them back, so a submission
            // that finds it full waits for one to leave, as taking output does.
            {
                let mut state = self.lock_outputs();
                while self.shared.frames_in_flight.load(Ordering::Relaxed) >= MAXIMUM_FRAMES_IN_FLIGHT {
                    state.caller_is_waiting_for_output = true;
                    state = self.shared.output_arrived.wait(state).unwrap();
                    state.caller_is_waiting_for_output = false;
                }
                self.shared.frames_in_flight.fetch_add(1, Ordering::Relaxed);
                state.in_flight_frames.push(InFlightFrame {
                    submission_id,
                    timestamp: coded_frame.presentation_timestamp(),
                    duration: coded_frame.duration(),
                    high_dynamic_range_metadata: bitstream_metadata.high_dynamic_range_metadata,
                    declared_alpha_type: bitstream_metadata.declared_alpha_type,
                    alpha_type_of_configuration: bitstream_metadata.alpha_type_of_configuration,
                });
            }

            let mut info_flags: VTDecodeInfoFlags = 0;
            let frame_reference = submission_id as usize as *mut c_void;
            // SAFETY: `session` and `sample_buffer` own references, and frame_reference is only handed back.
            status = unsafe {
                VTDecompressionSessionDecodeFrame(
                    session.session,
                    sample_buffer.reference(),
                    flags,
                    frame_reference,
                    &raw mut info_flags,
                )
            };
        }

        assert!(block_was_released);

        if status != NO_ERR {
            // The rejection can come out ahead of earlier frames still in the media engine.
            let mut state = self.lock_outputs();
            let _ = take_in_flight_frame_while_locked(&mut state, submission_id);
            note_frame_left_the_media_engine_while_locked(&self.shared);
            note_decode_failure_while_locked(
                &mut state,
                status,
                DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("VideoToolbox rejected a frame with status {status}"),
                ),
            );
            return Ok(());
        }
        self.awaiting_first_submitted_frame = false;
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        if let Some(session) = &self.session {
            // SAFETY: `session` owns the session, which only its Drop releases.
            unsafe { VTDecompressionSessionWaitForAsynchronousFrames(session.session) };
        }

        let mut state = self.lock_outputs();
        state.ready_outputs.mark_end_of_stream();
        release_frames_beyond_reorder_window_while_locked(&mut state);
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let mut state = self.lock_outputs();
        loop {
            if let Some(decode_failure) = state.ready_outputs.take_failure_at_front() {
                retire_frames_without_pictures_while_locked(&mut state);
                return Err(decode_failure);
            }

            if let Some(target) = target
                && let Some(ready_index) = ready_index_of_frame_covering_while_locked(&mut state, target)
            {
                return self.take_output_while_locked(&mut state, container_color_metadata, ready_index);
            }

            if !state.ready_outputs.is_empty() {
                return self.take_output_while_locked(&mut state, container_color_metadata, 0);
            }

            if state.ready_outputs.reached_end_of_stream() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "VideoToolbox has been drained",
                ));
            }
            if self.shared.frames_in_flight.load(Ordering::Relaxed) < MAXIMUM_FRAMES_IN_FLIGHT {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsMoreInput,
                    "VideoToolbox has no frame that later ones cannot precede",
                ));
            }

            state.caller_is_waiting_for_output = true;
            state = self.shared.output_arrived.wait(state).unwrap();
            state.caller_is_waiting_for_output = false;
        }
    }

    fn flush(&mut self) {
        self.bitstream_analysis.forget_stream();
        self.format_state.tracker.forget_reference_frame_sizes();
        self.awaiting_first_submitted_frame = true;

        let mut state = self.lock_outputs();
        // The media engine still hands back the frames it was decoding, which are discarded once nothing awaits them.
        state.in_flight_frames.clear();
        state.frames_held_for_reordering.clear();
        state.ready_outputs = ReadyOutputs::new();
        state.alpha_type_in_output_order = None;
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
