/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibGfx/VideoSurfaceImage.h>
#include <LibMediaCodecs/Codecs/AV1.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/Codecs/VP9.h>
#include <LibMediaCodecs/Codecs/VideoBitstreamMetadataTracker.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/Limits.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoToolbox/VideoToolboxVideoDecoder.h>

#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <dispatch/dispatch.h>
#include <sys/sysctl.h>

namespace Media::VideoToolbox {

struct VideoToolboxVideoDecoder::Session {
    AK_ALLOC_WITH_KMALLOC;

    explicit Session(VideoToolboxVideoDecoder& decoder)
        : decoder(decoder)
    {
    }

    ~Session()
    {
        if (session) {
            VTDecompressionSessionWaitForAsynchronousFrames(session);
            auto* drained_session = session;
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
                VTDecompressionSessionInvalidate(drained_session);
                CFRelease(drained_session);
            });
        }
        if (format_description)
            CFRelease(format_description);
    }

    VideoToolboxVideoDecoder& decoder;
    VTDecompressionSessionRef session { nullptr };
    CMVideoFormatDescriptionRef format_description { nullptr };
    CodingIndependentCodePoints cicp;
};

namespace {

template<typename T>
class RetainedRef {
public:
    RetainedRef() = default;
    explicit RetainedRef(T ref)
        : m_ref(ref)
    {
    }
    RetainedRef(RetainedRef const&) = delete;
    RetainedRef& operator=(RetainedRef const&) = delete;
    RetainedRef(RetainedRef&& other)
        : m_ref(exchange(other.m_ref, nullptr))
    {
    }
    ~RetainedRef()
    {
        if (m_ref)
            CFRelease(m_ref);
    }

    T ref() const { return m_ref; }
    T* out() { return &m_ref; }

private:
    T m_ref { nullptr };
};

// The media engine recycles a pixel buffer once nothing retains it, so retaining it is what keeps its surface's
// pixels in place while they are shown.
class PixelBufferContents final : public VideoSurfaceContents {
public:
    explicit PixelBufferContents(CVPixelBufferRef pixel_buffer)
        : m_pixel_buffer(CVPixelBufferRetain(pixel_buffer))
    {
    }

private:
    RetainedRef<CVPixelBufferRef> m_pixel_buffer;
};

// How many frames the media engine may be decoding before it has to hand one back.
constexpr size_t MAXIMUM_FRAMES_IN_FLIGHT = 4;

CMTime cm_time_from_duration(AK::Duration duration)
{
    return CMTimeMake(duration.to_nanoseconds(), 1'000'000'000);
}

CMVideoCodecType codec_type_from_codec_id(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP9:
        return kCMVideoCodecType_VP9;
    case CodecID::AV1:
        return kCMVideoCodecType_AV1;
    case CodecID::H264:
        return kCMVideoCodecType_H264;
    case CodecID::H265:
        return kCMVideoCodecType_HEVC;
    default:
        return 0;
    }
}

// How a stream's format is described to VideoToolbox, which is both what a session is created against and what a
// change in the stream is recognised by.
struct DecoderFormat {
    RetainedRef<CMVideoFormatDescriptionRef> description;
    RetainedRef<CFMutableDictionaryRef> destination_attributes;
    CodingIndependentCodePoints cicp;
    u8 reorder_frame_count { 0 };
    // Set where VideoToolbox has no software decoder for the format, or has one that accepts the format but then fails
    // every frame of it.
    bool requires_hardware_decoder { false };
};

// The parameter sets of H.264 and H.265 describe the stream's colours in their video usability information, which the
// format description made from them carries as extensions.
CodingIndependentCodePoints cicp_of_format_description(CMVideoFormatDescriptionRef description)
{
    auto string_extension = [&](CFStringRef key) -> CFStringRef {
        auto value = CMFormatDescriptionGetExtension(description, key);
        if (value == nullptr || CFGetTypeID(value) != CFStringGetTypeID())
            return nullptr;
        return static_cast<CFStringRef>(value);
    };
    auto full_range_flag = VideoFullRangeFlag::Unspecified;
    if (auto value = CMFormatDescriptionGetExtension(description, kCMFormatDescriptionExtension_FullRangeVideo); value != nullptr && CFGetTypeID(value) == CFBooleanGetTypeID())
        full_range_flag = CFBooleanGetValue(static_cast<CFBooleanRef>(value)) ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio;
    return {
        color_primaries_from_code_point(CVColorPrimariesGetIntegerCodePointForString(string_extension(kCMFormatDescriptionExtension_ColorPrimaries))),
        transfer_characteristics_from_code_point(CVTransferFunctionGetIntegerCodePointForString(string_extension(kCMFormatDescriptionExtension_TransferFunction))),
        matrix_coefficients_from_code_point(CVYCbCrMatrixGetIntegerCodePointForString(string_extension(kCMFormatDescriptionExtension_YCbCrMatrix))),
        full_range_flag,
    };
}

// H.264 and H.265 number their chroma formats alike.
Subsampling subsampling_of_chroma_format(u8 chroma_format_idc)
{
    switch (chroma_format_idc) {
    case 2:
        return Subsampling::yuv422();
    case 3:
        return Subsampling::yuv444();
    default:
        return Subsampling::yuv420();
    }
}

// A format description cannot express an identity matrix, so the colour description of the sequence parameter set is
// taken over it.
CodingIndependentCodePoints cicp_of_parameter_sets(CMVideoFormatDescriptionRef description, CodingIndependentCodePoints const& sequence_cicp)
{
    auto cicp = cicp_of_format_description(description);
    cicp.adopt_specified_values(sequence_cicp);
    return cicp;
}

bool format_description_contains_alpha(CMVideoFormatDescriptionRef description)
{
    auto contains_alpha = CMFormatDescriptionGetExtension(description, kCMFormatDescriptionExtension_ContainsAlphaChannel);
    return contains_alpha != nullptr && CFGetTypeID(contains_alpha) == CFBooleanGetTypeID() && CFBooleanGetValue(static_cast<CFBooleanRef>(contains_alpha));
}

// Left to choose for itself, a decoder hands back layouts that pack samples across element boundaries, which nothing
// downstream can sample or read. Asking for the documented biplanar formats keeps the output to one sample per
// component, in whichever range the stream is in.
// An RGB picture comes back with green, blue and red in place of luma and chroma. The decoder converts between ranges
// as if they were luma and chroma, so they are only asked for in the range the stream is in.
RetainedRef<CFMutableDictionaryRef> destination_attributes(u8 bit_depth, Subsampling subsampling, CodingIndependentCodePoints const& cicp, bool has_alpha = false)
{
    auto formats = Gfx::video_surface_pixel_formats_holding(bit_depth, subsampling, has_alpha);
    if (formats.is_empty() && has_alpha)
        formats = Gfx::video_surface_pixel_formats_holding(bit_depth, subsampling);
    if (formats.is_empty()) {
        formats = Gfx::video_surface_pixel_formats_holding(bit_depth, Subsampling::yuv420());
    } else if (cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling == Subsampling::yuv444()) {
        auto range = cicp.video_full_range_flag() == VideoFullRangeFlag::Studio ? VideoFullRangeFlag::Studio : VideoFullRangeFlag::Full;
        formats.remove_all_matching([&](auto const& format) { return format.range != range; });
    }

    RetainedRef<CFMutableArrayRef> pixel_format_numbers { CFArrayCreateMutable(kCFAllocatorDefault, formats.size(), &kCFTypeArrayCallBacks) };
    for (auto const& format : formats) {
        RetainedRef<CFNumberRef> number { CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &format.pixel_format) };
        CFArrayAppendValue(pixel_format_numbers.ref(), number.ref());
    }

    RetainedRef<CFMutableDictionaryRef> attributes { CFDictionaryCreateMutable(kCFAllocatorDefault, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(attributes.ref(), kCVPixelBufferPixelFormatTypeKey, pixel_format_numbers.ref());

    RetainedRef<CFMutableDictionaryRef> io_surface_properties { CFDictionaryCreateMutable(kCFAllocatorDefault, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(attributes.ref(), kCVPixelBufferIOSurfacePropertiesKey, io_surface_properties.ref());
    return attributes;
}

// The software H.264 decoder accepts a session for any profile, but fails every frame of a stream outside 8-bit 4:2:0 at
// High profile or below. Nothing short of decoding a frame reveals this.
bool software_decoder_can_decode(Codecs::H264::SequenceParameterSet const& sequence_parameter_set)
{
    constexpr u8 high_profile_idc = 100;
    constexpr u8 chroma_format_420 = 1;
    return sequence_parameter_set.profile_idc <= high_profile_idc
        && sequence_parameter_set.chroma_format_idc == chroma_format_420
        && sequence_parameter_set.bit_depth_luma == 8;
}

bool is_running_in_virtual_machine()
{
    static bool const running_in_virtual_machine = [] {
        int hypervisor_present = 0;
        size_t size = sizeof(hypervisor_present);
        if (sysctlbyname("kern.hv_vmm_present", &hypervisor_present, &size, nullptr, 0) != 0)
            return false;
        return hypervisor_present != 0;
    }();
    return running_in_virtual_machine;
}

DecoderErrorOr<VTDecompressionSessionRef> create_decompression_session(CodecID codec_id, DecoderFormat const& format, VTDecompressionOutputCallbackRecord const* callback)
{
    // A virtual machine's hardware decoding goes through paravirtualization, which leaks a connection per process.
    auto hardware_is_usable = !is_running_in_virtual_machine();
    if (format.requires_hardware_decoder && !hardware_is_usable)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "VideoToolbox has no decoder for this format"sv);

    auto dimensions = CMVideoFormatDescriptionGetDimensions(format.description.ref());
    if (dimensions.width < 1 || dimensions.height < 1 || video_frame_exceeds_limits(dimensions.width, dimensions.height))
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Video frame size is outside the supported limits"sv);

    VTRegisterSupplementalVideoDecoderIfAvailable(codec_type_from_codec_id(codec_id));

    RetainedRef<CFMutableDictionaryRef> specification { CFDictionaryCreateMutable(kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    if (format.requires_hardware_decoder)
        CFDictionarySetValue(specification.ref(), kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, kCFBooleanTrue);
    else
        CFDictionarySetValue(specification.ref(), kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder, hardware_is_usable ? kCFBooleanTrue : kCFBooleanFalse);

    VTDecompressionSessionRef session = nullptr;
    if (VTDecompressionSessionCreate(kCFAllocatorDefault, format.description.ref(), specification.ref(), format.destination_attributes.ref(), callback, &session) != noErr)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "VideoToolbox has no decoder for this format"sv);
    return session;
}

bool session_uses_hardware_decoder(VTDecompressionSessionRef session)
{
    RetainedRef<CFBooleanRef> uses_hardware;
    if (VTSessionCopyProperty(session, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, kCFAllocatorDefault, uses_hardware.out()) != noErr)
        return false;
    return uses_hardware.ref() != nullptr && CFBooleanGetValue(uses_hardware.ref());
}

}

struct FormatState {
    virtual ~FormatState() = default;

    virtual Codecs::StreamFormatTracker& format_tracker() = 0;

    // Takes whatever the frame says about the stream's format.
    virtual DecoderErrorOr<void> apply_coded_frame(CodedFrame const& coded_frame)
    {
        if (TRY(format_tracker().apply_coded_frame(coded_frame)))
            dirty = true;
        return {};
    }

    virtual Optional<DecoderFormat> decoder_format() const = 0;

    // Set while the tracked format may differ from the one the current session was built for.
    bool dirty { true };
    // Whether the last frame's picture is a random access point, which the pictures following it are associated with.
    bool access_unit_is_random_access_point { false };
    // Whether that random access point's leading pictures may reference pictures that precede it.
    bool access_unit_begins_open_gop { false };
    // Whether the last frame's picture is such a leading picture.
    bool access_unit_is_open_gop_leading_picture { false };
};

struct H264State final : FormatState {
    AK_ALLOC_WITH_KMALLOC;

    H264State()
        : tracker(ParsedCodec { CodecID::H264 })
    {
        tracker.follow_bitstream_metadata();
    }

    Codecs::H264StreamFormatTracker tracker;

    virtual Codecs::StreamFormatTracker& format_tracker() override { return tracker; }

    virtual Optional<DecoderFormat> decoder_format() const override
    {
        // All retained definitions fit inline, so assembling the platform's arrays never allocates.
        Vector<u8 const*, 288> set_pointers;
        Vector<size_t, 288> set_sizes;
        u8 reorder_frame_count = 0;
        u8 bit_depth = 8;
        // Only one sequence parameter set can describe the layout that frames are asked for in, so the first one does.
        Optional<Subsampling> subsampling;
        CodingIndependentCodePoints sequence_cicp;
        auto requires_hardware_decoder = false;
        auto const& parameter_sets = tracker.parameter_sets();
        for (auto const& set : parameter_sets.sequence_parameter_sets()) {
            set_pointers.append(set.nal_unit.data());
            set_sizes.append(set.nal_unit.size());
            // Bound every SPS a slice could select, without parsing slice headers to track activation.
            reorder_frame_count = max(reorder_frame_count, set.parameters.max_num_reorder_frames);
            bit_depth = max(bit_depth, set.parameters.bit_depth_luma);
            requires_hardware_decoder |= !software_decoder_can_decode(set.parameters);
            if (!subsampling.has_value()) {
                subsampling = subsampling_of_chroma_format(set.parameters.chroma_format_idc);
                sequence_cicp = set.parameters.cicp;
            }
        }
        if (set_pointers.is_empty())
            return {};
        auto sequence_count = set_pointers.size();
        for (auto const& set : parameter_sets.picture_parameter_sets()) {
            // A PPS may arrive before the SPS it references. Retain it until that SPS is available.
            if (!parameter_sets.sequence_parameter_set(set.parameters.seq_parameter_set_id))
                continue;
            set_pointers.append(set.nal_unit.data());
            set_sizes.append(set.nal_unit.size());
        }
        if (set_pointers.size() == sequence_count)
            return {};

        CMVideoFormatDescriptionRef description = nullptr;
        if (CMVideoFormatDescriptionCreateFromH264ParameterSets(kCFAllocatorDefault, set_pointers.size(), set_pointers.data(), set_sizes.data(), tracker.nal_unit_length_size(), &description) != noErr)
            return {};

        auto cicp = cicp_of_parameter_sets(description, sequence_cicp);
        return DecoderFormat { RetainedRef<CMVideoFormatDescriptionRef> { description }, destination_attributes(bit_depth, subsampling.value(), cicp), cicp, reorder_frame_count, requires_hardware_decoder };
    }
};

struct H265State final : FormatState {
    AK_ALLOC_WITH_KMALLOC;

    H265State()
        : tracker(ParsedCodec { CodecID::H265 })
    {
        tracker.follow_bitstream_metadata();
    }

    Codecs::H265StreamFormatTracker tracker;

    virtual Codecs::StreamFormatTracker& format_tracker() override { return tracker; }

    virtual DecoderErrorOr<void> apply_coded_frame(CodedFrame const& coded_frame) override
    {
        TRY(FormatState::apply_coded_frame(coded_frame));
        auto const& access_unit = tracker.access_unit();
        access_unit_is_random_access_point = access_unit.is_random_access_point;
        access_unit_begins_open_gop = access_unit.begins_open_gop;
        access_unit_is_open_gop_leading_picture = access_unit.is_open_gop_leading_picture;
        return {};
    }

    virtual Optional<DecoderFormat> decoder_format() const override
    {
        // All retained definitions fit inline, so assembling the platform's arrays never allocates.
        Vector<u8 const*, 96> set_pointers;
        Vector<size_t, 96> set_sizes;
        auto append = [&](auto const& set) {
            set_pointers.append(set.nal_unit.data());
            set_sizes.append(set.nal_unit.size());
        };

        // A set is only usable once everything it names has arrived. The platform requires at least one of each type,
        // and takes them in this order.
        u8 reorder_frame_count = 0;
        u8 bit_depth = 8;
        // Only one sequence parameter set can describe the layout that frames are asked for in, so the first one does.
        Optional<Subsampling> subsampling;
        CodingIndependentCodePoints sequence_cicp;
        auto const& parameter_sets = tracker.parameter_sets();
        for (auto const& set : parameter_sets.video_parameter_sets()) {
            auto is_referenced = false;
            for (auto const& sequence_set : parameter_sets.sequence_parameter_sets())
                is_referenced |= sequence_set.parameters.sps_video_parameter_set_id == set.parameters.vps_video_parameter_set_id;
            if (is_referenced)
                append(set);
        }
        if (set_pointers.is_empty())
            return {};

        auto video_count = set_pointers.size();
        for (auto const& set : parameter_sets.sequence_parameter_sets()) {
            if (!parameter_sets.video_parameter_set(set.parameters.sps_video_parameter_set_id))
                continue;
            append(set);
            // Bound every sequence set a slice could select, without parsing slice headers to track activation.
            reorder_frame_count = max(reorder_frame_count, set.parameters.sps_max_num_reorder_pics);
            bit_depth = max(bit_depth, set.parameters.bit_depth_luma);
            if (!subsampling.has_value()) {
                subsampling = subsampling_of_chroma_format(set.parameters.chroma_format_idc);
                sequence_cicp = set.parameters.cicp;
            }
        }
        if (set_pointers.size() == video_count)
            return {};

        auto sequence_count = set_pointers.size();
        for (auto const& set : parameter_sets.picture_parameter_sets()) {
            // A picture set may arrive before the sequence set it names, which in turn needs its own video set.
            auto const* sequence_set = parameter_sets.sequence_parameter_set(set.parameters.pps_seq_parameter_set_id);
            if (sequence_set == nullptr || !parameter_sets.video_parameter_set(sequence_set->parameters.sps_video_parameter_set_id))
                continue;
            append(set);
        }
        if (set_pointers.size() == sequence_count)
            return {};

        for (auto const& set : parameter_sets.enhancement_layer_sets())
            append(set);

        CMVideoFormatDescriptionRef description = nullptr;
        if (CMVideoFormatDescriptionCreateFromHEVCParameterSets(kCFAllocatorDefault, set_pointers.size(), set_pointers.data(), set_sizes.data(), tracker.nal_unit_length_size(), nullptr, &description) != noErr)
            return {};

        auto cicp = cicp_of_parameter_sets(description, sequence_cicp);
        auto attributes = destination_attributes(bit_depth, subsampling.value(), cicp, format_description_contains_alpha(description));
        return DecoderFormat { RetainedRef<CMVideoFormatDescriptionRef> { description }, move(attributes), cicp, reorder_frame_count };
    }
};

static Optional<DecoderFormat> vp9_decoder_format(Codecs::VP9::FrameHeader const& header)
{
    // VP9 has no parameter set based constructor, so its format description carries the configuration box that a
    // container would, built from what the bitstream itself said. The box starts with its version and flags.
    auto record = Codecs::VP9::configuration_record(header.parameters());
    Array<u8, 12> configuration_box {};
    configuration_box[0] = 1;
    record.span().copy_to(configuration_box.span().slice(4));
    RetainedRef<CFDataRef> configuration_data { CFDataCreate(kCFAllocatorDefault, configuration_box.data(), configuration_box.size()) };
    RetainedRef<CFMutableDictionaryRef> atoms { CFDictionaryCreateMutable(kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(atoms.ref(), CFSTR("vpcC"), configuration_data.ref());

    RetainedRef<CFMutableDictionaryRef> extensions { CFDictionaryCreateMutable(kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(extensions.ref(), kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, atoms.ref());

    CMVideoFormatDescriptionRef description = nullptr;
    if (CMVideoFormatDescriptionCreate(kCFAllocatorDefault, kCMVideoCodecType_VP9, header.size.width(), header.size.height(), extensions.ref(), &description) != noErr)
        return {};

    return DecoderFormat {
        .description = RetainedRef<CMVideoFormatDescriptionRef> { description },
        .destination_attributes = destination_attributes(header.bit_depth, Subsampling::yuv420(), header.color_parameters.cicp),
        .cicp = header.color_parameters.cicp,
        .requires_hardware_decoder = true,
    };
}

struct VP9State final : FormatState {
    AK_ALLOC_WITH_KMALLOC;

    VP9State()
        : tracker(ParsedCodec { CodecID::VP9 })
    {
        tracker.follow_bitstream_metadata();
    }

    Codecs::VP9StreamFormatTracker tracker;

    virtual Codecs::StreamFormatTracker& format_tracker() override { return tracker; }

    virtual Optional<DecoderFormat> decoder_format() const override
    {
        auto const& header = tracker.frame_header();
        if (!header.has_value())
            return {};
        return vp9_decoder_format(*header);
    }
};

static Optional<DecoderFormat> av1_decoder_format(Codecs::AV1::SequenceHeader const& sequence_header)
{
    auto const& parameters = sequence_header.parameters;
    auto configuration_record = Codecs::AV1::configuration_record(parameters);
    RetainedRef<CFDataRef> configuration_data { CFDataCreate(kCFAllocatorDefault, configuration_record.data(), configuration_record.size()) };
    RetainedRef<CFMutableDictionaryRef> atoms { CFDictionaryCreateMutable(kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(atoms.ref(), CFSTR("av1C"), configuration_data.ref());

    RetainedRef<CFMutableDictionaryRef> extensions { CFDictionaryCreateMutable(kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) };
    CFDictionarySetValue(extensions.ref(), kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, atoms.ref());

    auto size = sequence_header.max_frame_size;
    CMVideoFormatDescriptionRef description = nullptr;
    if (CMVideoFormatDescriptionCreate(kCFAllocatorDefault, kCMVideoCodecType_AV1, size.width(), size.height(), extensions.ref(), &description) != noErr)
        return {};

    return DecoderFormat {
        .description = RetainedRef<CMVideoFormatDescriptionRef> { description },
        .destination_attributes = destination_attributes(parameters.bit_depth, Subsampling::yuv420(), parameters.optional_fields.cicp),
        .cicp = parameters.optional_fields.cicp,
        .requires_hardware_decoder = true,
    };
}

struct AV1State final : FormatState {
    AK_ALLOC_WITH_KMALLOC;

    AV1State()
        : tracker(ParsedCodec { CodecID::AV1 })
    {
        tracker.follow_bitstream_metadata();
    }

    Codecs::AV1StreamFormatTracker tracker;

    virtual Codecs::StreamFormatTracker& format_tracker() override { return tracker; }

    virtual Optional<DecoderFormat> decoder_format() const override
    {
        auto const& sequence_header = tracker.sequence_header();
        if (!sequence_header.has_value())
            return {};
        return av1_decoder_format(*sequence_header);
    }
};

static DecoderErrorOr<NonnullOwnPtr<FormatState>> create_format_state(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    switch (codec_id) {
    case CodecID::H264: {
        auto state = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) H264State));
        TRY(state->tracker.apply_configuration(codec_initialization_data));
        return state;
    }
    case CodecID::H265: {
        auto state = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) H265State));
        TRY(state->tracker.apply_configuration(codec_initialization_data));
        return state;
    }
    case CodecID::VP9:
        return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) VP9State));
    case CodecID::AV1:
        return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) AV1State));
    default:
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "VideoToolbox has no decoder for codec {}", codec_id);
    }
}

static Optional<DecoderFormat> decoder_format_for_parsed_codec(ParsedCodec const& codec)
{
    static constexpr Gfx::IntSize GENERALLY_SUPPORTED_SIZE { 640, 480 };

    switch (codec.codec_id()) {
    case CodecID::VP9: {
        auto parameters = codec.vp9_parameters();
        if (!parameters.has_value())
            return {};
        return vp9_decoder_format({ parameters->profile, parameters->bit_depth, GENERALLY_SUPPORTED_SIZE, parameters->color_parameters });
    }
    case CodecID::AV1: {
        auto parameters = codec.av1_parameters();
        if (!parameters.has_value())
            return {};
        return av1_decoder_format({ *parameters, GENERALLY_SUPPORTED_SIZE });
    }
    case CodecID::H264: {
        auto parameters = codec.h264_parameters();
        if (!parameters.has_value())
            return {};
        auto profile = parameters->profile();
        if (!profile.has_value())
            return {};
        auto record = Codecs::H264::representative_configuration_record_for_profile(*profile);
        H264State state;
        if (state.tracker.apply_configuration(record).is_error())
            return {};
        return state.decoder_format();
    }
    case CodecID::H265: {
        auto parameters = codec.h265_parameters();
        if (!parameters.has_value())
            return {};
        auto profile = parameters->profile();
        if (!profile.has_value())
            return {};
        auto record = Codecs::H265::representative_configuration_record_for_profile(*profile);
        H265State state;
        if (state.tracker.apply_configuration(record).is_error())
            return {};
        return state.decoder_format();
    }
    default:
        return {};
    }
}

static Optional<DecoderCapabilities> probe_decoder_capabilities(ParsedCodec const& codec)
{
    auto format = decoder_format_for_parsed_codec(codec);
    if (!format.has_value())
        return {};

    auto session_or_error = create_decompression_session(codec.codec_id(), *format, nullptr);
    if (session_or_error.is_error())
        return {};
    auto* session = session_or_error.release_value();

    auto uses_hardware = format->requires_hardware_decoder || session_uses_hardware_decoder(session);
    VTDecompressionSessionInvalidate(session);
    CFRelease(session);
    return DecoderCapabilities { .smooth = true, .power_efficient = uses_hardware };
}

Optional<DecoderCapabilities> VideoToolboxVideoDecoder::capabilities(ParsedCodec const& codec)
{
    if (codec_type_from_codec_id(codec.codec_id()) == 0)
        return {};

    auto support_key = normalize_parsed_codec_for_support_keying(codec);

    // Building a session to answer this costs enough that the answer is worth keeping.
    static NeverDestroyed<Mutex> support_mutex;
    static NeverDestroyed<HashMap<ParsedCodec, Optional<DecoderCapabilities>>> capabilities_by_format;

    MutexLocker locker { *support_mutex };
    auto cached_capabilities = capabilities_by_format->get(support_key);
    if (cached_capabilities.has_value())
        return *cached_capabilities;

    auto capabilities = probe_decoder_capabilities(support_key);
    capabilities_by_format->set(support_key, capabilities);
    return capabilities;
}

DecoderErrorOr<NonnullOwnPtr<VideoToolboxVideoDecoder>> VideoToolboxVideoDecoder::try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (codec_type_from_codec_id(codec_id) == 0)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "VideoToolbox has no decoder for codec {}", codec_id);

    auto format_state = TRY(create_format_state(codec_id, codec_initialization_data));
    return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) VideoToolboxVideoDecoder(codec_id, move(format_state))));
}

VideoToolboxVideoDecoder::VideoToolboxVideoDecoder(CodecID codec_id, NonnullOwnPtr<FormatState> format_state)
    : m_codec_id(codec_id)
    , m_name(MUST(String::formatted("VideoToolbox {}", codec_id)))
    , m_format_state(move(format_state))
{
}

VideoToolboxVideoDecoder::~VideoToolboxVideoDecoder()
{
    // Tearing down the session hands the media engine's remaining frames to the output callback, which touches
    // members that would otherwise already be gone by the time the session is destroyed.
    m_session.clear();
}

DecoderErrorOr<void> VideoToolboxVideoDecoder::ensure_session_for_frame(CodedFrame const& coded_frame)
{
    TRY(m_format_state->apply_coded_frame(coded_frame));
    if (!m_format_state->dirty && m_session)
        return {};

    auto format = m_format_state->decoder_format();
    if (!format.has_value())
        return DecoderError::corrupted("The stream has not described a usable format"sv);

    if (m_session != nullptr && CMFormatDescriptionEqual(format->description.ref(), m_session->format_description)) {
        m_format_state->dirty = false;
        MutexLocker locker { m_output_mutex };
        m_reorder_frame_count = format->reorder_frame_count;
        return {};
    }

    // Session teardown is deferred until after session creation, since we wait for in-flight frames in its destructor.
    // This allows the in-flight frames to be processed while the new session is being initialized.
    auto old_session = move(m_session);

    auto session = make<Session>(*this);
    session->cicp = format->cicp;
    session->format_description = static_cast<CMVideoFormatDescriptionRef>(CFRetain(format->description.ref()));

    VTDecompressionOutputCallbackRecord callback {
        [](void* session_reference, void* frame_reference, OSStatus status, VTDecodeInfoFlags, CVImageBufferRef image_buffer, CMTime, CMTime) {
            auto& session = *static_cast<Session*>(session_reference);
            session.decoder.note_decode_completed(session.cicp, static_cast<u64>(reinterpret_cast<uintptr_t>(frame_reference)), status, image_buffer);
        },
        session.ptr()
    };
    session->session = TRY(create_decompression_session(m_codec_id, *format, &callback));
    auto kind = session_uses_hardware_decoder(session->session) ? "Hardware"sv : "Software"sv;
    m_name = MUST(String::formatted("{} (VideoToolbox {})", kind, m_codec_id));

    {
        MutexLocker locker { m_output_mutex };
        m_reorder_frame_count = format->reorder_frame_count;
    }
    m_format_state->dirty = false;
    m_session = move(session);
    m_awaiting_first_submitted_frame = true;
    return {};
}

void VideoToolboxVideoDecoder::retire_frames_without_pictures_while_locked()
{
    while (!m_outputs.is_empty() && !m_outputs.first().surface && may_pull_frame_from_reorder_queue_while_locked()) {
        if (auto declared_alpha_type = m_outputs.take_first().declared_alpha_type; declared_alpha_type.has_value())
            m_alpha_type_in_output_order = declared_alpha_type;
    }
}

void VideoToolboxVideoDecoder::note_decode_completed(CodingIndependentCodePoints const& cicp, u64 submission_id, i32 status, void* image_buffer)
{
    auto completion = DecodeCompletion::ProducedNothing;
    auto caller_needs_waking = false;
    {
        MutexLocker locker { m_output_mutex };

        if (auto frame = take_in_flight_frame_while_locked(submission_id); frame.has_value()) {
            auto color_metadata = frame->high_dynamic_range_metadata;
            color_metadata.cicp = cicp;
            if (status != noErr)
                note_decode_failure_while_locked(status);
            else if (image_buffer != nullptr)
                enqueue_decoded_output_while_locked(color_metadata, frame.value(), image_buffer);
            auto frame_was_decoded_for_reference_only = status == noErr && image_buffer == nullptr;
            if (frame_was_decoded_for_reference_only) {
                insert_output_in_presentation_order_while_locked({
                    .surface = nullptr,
                    .contents = nullptr,
                    .timestamp = frame->timestamp,
                    .duration = frame->duration,
                    .size = {},
                    .bit_depth = 0,
                    .subsampling = {},
                    .color_metadata = {},
                    .has_alpha = false,
                    .declared_alpha_type = frame->declared_alpha_type,
                    .alpha_type_of_configuration = frame->alpha_type_of_configuration,
                });
            }
            if (!frame_was_decoded_for_reference_only)
                completion = DecodeCompletion::ProducedOutput;
        }

        note_frame_left_the_media_engine_while_locked();
        auto decodes_finished = m_frames_in_flight.load(AK::MemoryOrder::memory_order_relaxed) == 0;
        caller_needs_waking = (completion == DecodeCompletion::ProducedOutput || decodes_finished) && !m_caller_is_waiting_for_output;
    }

    if (caller_needs_waking && m_decode_completed_callback)
        m_decode_completed_callback(completion);
}

Optional<VideoToolboxVideoDecoder::InFlightFrame> VideoToolboxVideoDecoder::take_in_flight_frame_while_locked(u64 submission_id)
{
    for (size_t index = 0; index < m_in_flight_frames.size(); index++) {
        if (m_in_flight_frames[index].submission_id == submission_id)
            return m_in_flight_frames.take(index);
    }
    return {};
}

void VideoToolboxVideoDecoder::note_frame_left_the_media_engine_while_locked()
{
    auto previous = m_frames_in_flight.fetch_sub(1, AK::MemoryOrder::memory_order_relaxed);
    VERIFY(previous > 0);
    m_output_arrived.broadcast();
}

void VideoToolboxVideoDecoder::note_decode_failure_while_locked(i32 status)
{
    if (m_decode_failure.has_value())
        return;
    m_decode_failure = DecoderError::format(DecoderErrorCategory::Corrupted, "VideoToolbox failed to decode a frame with status {}", status);
}

void VideoToolboxVideoDecoder::insert_output_in_presentation_order_while_locked(DecodedOutput&& output)
{
    auto insertion_index = m_outputs.size();
    while (insertion_index > 0 && m_outputs[insertion_index - 1].timestamp > output.timestamp)
        insertion_index--;
    m_outputs.insert(insertion_index, move(output));
    retire_frames_without_pictures_while_locked();
}

void VideoToolboxVideoDecoder::enqueue_decoded_output_while_locked(ColorMetadata const& color_metadata, InFlightFrame const& frame, void* image_buffer)
{
    auto* pixel_buffer = static_cast<CVPixelBufferRef>(image_buffer);
    auto* io_surface = CVPixelBufferGetIOSurface(pixel_buffer);
    if (io_surface == nullptr)
        return;

    auto surface_or_error = VideoSurface::create(Core::IOSurfaceHandle::from_ref(io_surface));
    if (surface_or_error.is_error())
        return;

    auto pixel_format = Gfx::video_surface_pixel_format(CVPixelBufferGetPixelFormatType(pixel_buffer));
    if (!pixel_format.has_value())
        return;

    if (m_decode_failure.has_value())
        return;

    auto contents_or_error = try_make_ref_counted<PixelBufferContents>(pixel_buffer);
    if (contents_or_error.is_error())
        return;

    DecodedOutput output {
        .surface = surface_or_error.release_value(),
        .contents = contents_or_error.release_value(),
        .timestamp = frame.timestamp,
        .duration = frame.duration,
        .size = { static_cast<int>(CVPixelBufferGetWidth(pixel_buffer)), static_cast<int>(CVPixelBufferGetHeight(pixel_buffer)) },
        .bit_depth = pixel_format->bit_depth,
        .subsampling = pixel_format->subsampling,
        .color_metadata = color_metadata,
        .has_alpha = pixel_format->has_alpha,
        .declared_alpha_type = frame.declared_alpha_type,
        .alpha_type_of_configuration = frame.alpha_type_of_configuration,
    };
    if (pixel_format->has_alpha) {
        output.color_metadata.cicp.set_video_full_range_flag(pixel_format->range);
    }
    insert_output_in_presentation_order_while_locked(move(output));
}

bool VideoToolboxVideoDecoder::has_any_decode_in_progress() const
{
    MutexLocker locker { m_output_mutex };
    if (m_frames_in_flight.load(AK::MemoryOrder::memory_order_relaxed) > 0)
        return true;
    // Output held back for reordering waits for more coded data, so only output that can be taken now counts.
    return may_pull_frame_from_reorder_queue_while_locked() || m_decode_failure.has_value();
}

DecoderErrorOr<void> VideoToolboxVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    if (m_reached_end_of_stream)
        return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "VideoToolbox has been drained"sv);

    TRY(ensure_session_for_frame(coded_frame));

    if (m_format_state->access_unit_begins_open_gop)
        m_discarding_open_gop_leading_pictures = m_awaiting_first_submitted_frame;
    else if (m_format_state->access_unit_is_random_access_point)
        m_discarding_open_gop_leading_pictures = false;
    if (m_discarding_open_gop_leading_pictures && m_format_state->access_unit_is_open_gop_leading_picture)
        return {};

    auto data = coded_frame.data();

    auto block_was_released = false;
    CMBlockBufferCustomBlockSource block_source {};
    block_source.version = kCMBlockBufferCustomBlockSourceVersion;
    block_source.AllocateBlock = nullptr;
    block_source.FreeBlock = [](void* reference, void*, size_t) { *static_cast<bool*>(reference) = true; };
    block_source.refCon = &block_was_released;

    OSStatus status = noErr;
    auto submission_id = m_next_submission_id++;
    {
        RetainedRef<CMBlockBufferRef> block_buffer;
        if (CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, const_cast<u8*>(data.data()), data.size(), nullptr, &block_source, 0, data.size(), 0, block_buffer.out()) != noErr)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate a VideoToolbox block buffer"sv);

        CMSampleTimingInfo timing {
            .duration = cm_time_from_duration(coded_frame.duration()),
            .presentationTimeStamp = cm_time_from_duration(coded_frame.presentation_timestamp()),
            .decodeTimeStamp = cm_time_from_duration(coded_frame.decode_timestamp()),
        };
        size_t sample_size = data.size();
        RetainedRef<CMSampleBufferRef> sample_buffer;
        if (CMSampleBufferCreate(kCFAllocatorDefault, block_buffer.ref(), true, nullptr, nullptr, m_session->format_description, 1, 1, &timing, 1, &sample_size, sample_buffer.out()) != noErr)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to assemble a VideoToolbox sample buffer"sv);

        VTDecodeFrameFlags flags = kVTDecodeFrame_EnableAsynchronousDecompression;
        if (intent == DecodeIntent::Reference)
            flags |= kVTDecodeFrame_DoNotOutputFrame;

        // The media engine keeps decoding the frames a flush discarded until it hands them back, so a submission
        // that finds it full waits for one to leave, as taking output does.
        {
            MutexLocker locker { m_output_mutex };
            while (m_frames_in_flight.load(AK::MemoryOrder::memory_order_relaxed) >= MAXIMUM_FRAMES_IN_FLIGHT) {
                m_caller_is_waiting_for_output = true;
                m_output_arrived.wait();
                m_caller_is_waiting_for_output = false;
            }
            m_frames_in_flight.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
            auto const& bitstream_metadata_tracker = m_format_state->format_tracker().bitstream_metadata_tracker();
            m_in_flight_frames.append({ submission_id, coded_frame.presentation_timestamp(), coded_frame.duration(), bitstream_metadata_tracker.metadata(), bitstream_metadata_tracker.alpha_type_declared_by_frame(), bitstream_metadata_tracker.alpha_type_of_configuration() });
        }

        VTDecodeInfoFlags info_flags = 0;
        auto* frame_reference = reinterpret_cast<void*>(static_cast<uintptr_t>(submission_id));
        status = VTDecompressionSessionDecodeFrame(m_session->session, sample_buffer.ref(), flags, frame_reference, &info_flags);
    }

    VERIFY(block_was_released);

    if (status != noErr) {
        MutexLocker locker { m_output_mutex };
        (void)take_in_flight_frame_while_locked(submission_id);
        note_frame_left_the_media_engine_while_locked();
        return DecoderError::format(DecoderErrorCategory::Corrupted, "VideoToolbox rejected a frame with status {}", status);
    }
    m_awaiting_first_submitted_frame = false;
    return {};
}

void VideoToolboxVideoDecoder::signal_end_of_stream()
{
    if (m_session != nullptr)
        VTDecompressionSessionWaitForAsynchronousFrames(m_session->session);

    MutexLocker locker { m_output_mutex };
    m_reached_end_of_stream = true;
    retire_frames_without_pictures_while_locked();
}

bool VideoToolboxVideoDecoder::may_pull_frame_from_reorder_queue_while_locked() const
{
    auto frames_that_may_still_be_preceded = m_reorder_frame_count;
    if (m_reached_end_of_stream)
        frames_that_may_still_be_preceded = 0;
    return m_outputs.size() > frames_that_may_still_be_preceded;
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> VideoToolboxVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target)
{
    MutexLocker locker { m_output_mutex };
    while (true) {
        // The end of the stream lets every frame be pulled, those without pictures included.
        retire_frames_without_pictures_while_locked();

        // The frame covering a target is the one the caller is after, and nothing decoded later can precede it, so
        // it need not wait behind the reorder window.
        if (target.has_value()) {
            for (size_t index = 0; index < m_outputs.size(); index++) {
                auto const& output = m_outputs[index];
                if (!output.surface || *target < output.timestamp || *target >= output.timestamp + output.duration)
                    continue;
                auto frame = TRY(adopt_output_while_locked(container_color_metadata, index));
                // Everything the covering frame was queued behind precedes the target.
                m_outputs.remove(0, index + 1);
                retire_frames_without_pictures_while_locked();
                return frame;
            }
        }

        if (may_pull_frame_from_reorder_queue_while_locked())
            break;

        if (m_decode_failure.has_value())
            return m_decode_failure.release_value();
        if (m_reached_end_of_stream)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "VideoToolbox has been drained"sv);
        if (m_frames_in_flight < MAXIMUM_FRAMES_IN_FLIGHT)
            return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "VideoToolbox has no frame that later ones cannot precede"sv);

        m_caller_is_waiting_for_output = true;
        m_output_arrived.wait();
        m_caller_is_waiting_for_output = false;
    }

    auto frame = TRY(adopt_output_while_locked(container_color_metadata, 0));
    m_outputs.remove(0);
    retire_frames_without_pictures_while_locked();
    return frame;
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> VideoToolboxVideoDecoder::adopt_output_while_locked(ColorMetadata const& container_color_metadata, size_t index)
{
    auto const& output = m_outputs[index];

    auto storage = m_surface_budget->try_hold(*output.surface, *output.contents);
    if (!storage)
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video surface the decoder may hand out is held elsewhere"sv);

    auto color_metadata = container_color_metadata;
    color_metadata.adopt_specified_values(output.color_metadata);

    // Every output queued ahead of this one precedes it, whether or not it is handed out.
    for (size_t preceding_index = 0; preceding_index <= index; preceding_index++) {
        if (auto declared_alpha_type = m_outputs[preceding_index].declared_alpha_type; declared_alpha_type.has_value())
            m_alpha_type_in_output_order = declared_alpha_type;
    }
    Optional<Gfx::AlphaType> alpha_type;
    if (output.has_alpha)
        alpha_type = m_alpha_type_in_output_order.value_or(output.alpha_type_of_configuration);

    return DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(
        output.timestamp, output.duration, output.size.to_type<u32>(),
        output.bit_depth, output.subsampling, move(color_metadata), storage.release_nonnull(), alpha_type));
}

void VideoToolboxVideoDecoder::flush()
{
    m_reached_end_of_stream = false;
    m_awaiting_first_submitted_frame = true;
    m_format_state->format_tracker().bitstream_metadata_tracker().forget_stream();

    MutexLocker locker { m_output_mutex };
    // The media engine still hands back the frames it was decoding, which are discarded once nothing awaits them.
    m_in_flight_frames.clear();
    m_outputs.clear();
    m_decode_failure.clear();
    m_alpha_type_in_output_order = {};
}

}
