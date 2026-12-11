/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecodeCompletionQueue.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibMediaCodecs/VideoSurfaceCache.h>
#include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundation.h>
#include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundationVideoDecoder.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

#include <d3d12.h>
#include <mfd3d12.h>

namespace Media::WindowsMediaFoundation {

// What the transform's output stream currently produces, which can change between any two frames.
struct OutputFormat {
    GUID subtype { GUID_NULL };
    u8 bit_depth { 8 };
    // The buffers are padded out to the decoder's block size, and the aperture is the part that is displayed.
    Gfx::Size<u32> frame_size;
    Gfx::Point<u32> aperture_offset;
    Gfx::Size<u32> aperture_size;
    i32 default_stride { 0 };
};

struct WindowsMediaFoundationVideoDecoder::DecodedOutput {
    ComPtr<IMFSample> sample;
    OutputFormat format;
    AK::Duration timestamp;
    AK::Duration duration;
    ColorMetadata high_dynamic_range_metadata;
};

struct WindowsMediaFoundationVideoDecoder::Transform {
    AK_ALLOC_WITH_KMALLOC;

    ~Transform()
    {
        if (ready_event != nullptr)
            CloseHandle(ready_event);
        if (decoder_thread_ready_event != nullptr)
            CloseHandle(decoder_thread_ready_event);
    }

    ComPtr<IMFTransform> transform;
    OutputFormat output_format;
    // Absent until the transform has accepted an output type.
    Optional<OutputStreamInfo> output_stream_info;

    // The rest are only used when the transform decodes into textures.
    // Signaled once the output being completed has been decoded.
    HANDLE ready_event { nullptr };
    HANDLE decoder_thread_ready_event { nullptr };
    // The transform recycles its textures, so each is shared once and its surface is handed out again. The textures are
    // kept alive alongside, so that none of them can be freed while the cache names it.
    struct CachedTexture {
        ComPtr<ID3D12Resource> texture;
    };
    VideoSurfaceCache surface_cache;
    Vector<CachedTexture> textures_in_surface_cache;
    // A sample that the transform has not taken yet. It refuses input while it holds an output, which stays in it while
    // the most outputs that may wait have been taken out, so the sample is given again once one of those is handed out.
    ComPtr<IMFSample> pending_input;
    bool pending_input_awaits_drain { false };
};

// Media Foundation hands frames back in presentation order, once nothing decoded later could precede them.
struct WindowsMediaFoundationVideoDecoder::CompletionQueue : public DecodeCompletionQueue<DecodedOutput, DecodedOutput> {
    AK_ALLOC_WITH_KMALLOC;
};

namespace {

// The transform takes input without limit, so input waits until fewer than this many frames are decoding.
constexpr size_t MAXIMUM_FRAMES_DECODING = 2;

// The in-box H.264 decoder allocates only this many textures beyond those it decodes from, and stalls for good, with no
// error, once every one is held. So besides the frames held elsewhere, only a few are taken out of it to wait here.
constexpr u32 MAXIMUM_WAITING_TEXTURES = 4;
constexpr u32 OUTPUT_TEXTURE_COUNT = VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT + MAXIMUM_WAITING_TEXTURES;

// Keeps a decoded texture out of the transform's pool, so that it is not decoded over while it is held anywhere.
class DecodedSampleContents final : public VideoSurfaceContents {
public:
    explicit DecodedSampleContents(ComPtr<IMFSample> sample)
        : m_sample(move(sample))
    {
    }

private:
    ComPtr<IMFSample> m_sample;
};

Optional<GUID> input_subtype_for_codec(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::H264:
        return MFVideoFormat_H264;
    case CodecID::H265:
        return MFVideoFormat_HEVC;
    default:
        return {};
    }
}

ComPtr<IMFMediaType> create_input_type(GUID const& subtype, Optional<Gfx::Size<u32>> coded_size)
{
    ComPtr<IMFMediaType> type;
    if (FAILED(MFCreateMediaType(&type)))
        return nullptr;
    if (FAILED(type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video)))
        return nullptr;
    if (FAILED(type->SetGUID(MF_MT_SUBTYPE, subtype)))
        return nullptr;
    if (FAILED(type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive)))
        return nullptr;
    if (coded_size.has_value() && FAILED(MFSetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, coded_size->width(), coded_size->height())))
        return nullptr;
    return type;
}

// The HEVC decoder refuses to produce any output format, or to take input, until it is told the picture size.
Optional<Gfx::Size<u32>> coded_size_from_configuration(CodecID codec_id, ReadonlyBytes configuration)
{
    if (codec_id != CodecID::H265)
        return {};
    auto sets = Codecs::H265::parse_parameter_sets_from_configuration_record(configuration);
    if (!sets.has_value())
        return {};
    for (auto nal_unit : sets->sequence) {
        auto sequence_set = Codecs::H265::parse_sequence_parameter_set(nal_unit);
        if (sequence_set.has_value())
            return Gfx::Size<u32> { sequence_set->pic_width_in_luma_samples, sequence_set->pic_height_in_luma_samples };
    }
    return {};
}

// The HEVC decoder decodes pictures narrower or shorter than this in software, and handing those out as textures leaves
// the Direct3D 12 device removed with an internal driver error.
constexpr u32 MINIMUM_HEVC_TEXTURE_DIMENSION = 144;

DecoderErrorOr<void> refuse_size_that_cannot_be_decoded_into_textures(CodecID codec_id, Gfx::Size<u32> size)
{
    if (codec_id != CodecID::H265)
        return {};
    if (size.width() >= MINIMUM_HEVC_TEXTURE_DIMENSION && size.height() >= MINIMUM_HEVC_TEXTURE_DIMENSION)
        return {};
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "Media Foundation cannot decode {}x{} {} into textures", size.width(), size.height(), codec_id);
}

bool can_decode_into_textures(ParsedCodec const& codec)
{
    // A process with no device has not necessarily set its features up either.
    auto* device = D3D12VideoDevice::the();
    if (device == nullptr)
        return false;
    auto feature = PlatformFeatures::Feature::D3D12VideoMediaFoundationH265;
    if (codec.codec_id() == CodecID::H264)
        feature = PlatformFeatures::Feature::D3D12VideoMediaFoundationH264;
    if (!PlatformFeatures::ProcessFeatures::the().is_enabled(feature))
        return false;
    device->end_process_if_removed();
    return device->decodes(codec);
}

DecoderErrorOr<ComPtr<IMFDXGIDeviceManager>> create_device_manager()
{
    UINT reset_token = 0;
    ComPtr<IMFDXGIDeviceManager> device_manager;
    if (FAILED(MFCreateDXGIDeviceManager(&reset_token, &device_manager)))
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to create a Media Foundation device manager"sv);
    if (FAILED(device_manager->ResetDevice(D3D12VideoDevice::the()->device(), reset_token)))
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation cannot decode on the Direct3D 12 device"sv);
    return device_manager;
}

bool prepare_transform_to_decode_into_textures(IMFTransform& transform, IMFDXGIDeviceManager& device_manager)
{
    ComPtr<IMFAttributes> attributes;
    if (FAILED(transform.GetAttributes(&attributes)))
        return false;
    // The output sample count has to be set before the transform is given its input type.
    if (FAILED(attributes->SetUINT32(MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, OUTPUT_TEXTURE_COUNT)))
        return false;
    if (FAILED(attributes->SetUINT32(MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, OUTPUT_TEXTURE_COUNT)))
        return false;
    // Otherwise the H.264 decoder holds on to dozens of frames before handing any out, more than its textures allow.
    if (FAILED(attributes->SetUINT32(MF_LOW_LATENCY, TRUE)))
        return false;
    if (FAILED(transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, reinterpret_cast<ULONG_PTR>(&device_manager))))
        return false;

    // Only a texture in a shared heap has a handle that another process can open it through.
    ComPtr<IMFAttributes> output_attributes;
    if (FAILED(transform.GetOutputStreamAttributes(0, &output_attributes)))
        return false;
    return SUCCEEDED(output_attributes->SetUINT32(MF_SA_D3D12_HEAP_FLAGS, D3D12_HEAP_FLAG_SHARED));
}

DecoderErrorOr<ComPtr<IMFTransform>> create_transform(CodecID codec_id, Optional<Gfx::Size<u32>> coded_size = {}, IMFDXGIDeviceManager* device_manager = nullptr)
{
    auto subtype = input_subtype_for_codec(codec_id);
    if (!subtype.has_value())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "Media Foundation has no decoder for codec {}", codec_id);

    auto input_type = create_input_type(subtype.value(), coded_size);
    if (!input_type)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to create a Media Foundation media type"sv);
    if (device_manager == nullptr)
        return create_decoder_transform(codec_id, *input_type.Get());
    return create_decoder_transform(codec_id, *input_type.Get(), [&](IMFTransform& transform) {
        return prepare_transform_to_decode_into_textures(transform, *device_manager);
    });
}

bool profile_is_decodable(ParsedCodec const& codec)
{
    switch (codec.codec_id()) {
    case CodecID::H264: {
        auto parameters = codec.h264_parameters();
        if (!parameters.has_value())
            return true;
        auto profile = parameters->profile();
        if (!profile.has_value())
            return false;
        // The decoder Windows ships handles 8-bit 4:2:0 only.
        using Profile = Codecs::H264::Profile;
        return first_is_one_of(*profile, Profile::Baseline, Profile::Main, Profile::High);
    }
    case CodecID::H265: {
        auto parameters = codec.h265_parameters();
        if (!parameters.has_value())
            return true;
        auto profile = parameters->profile();
        if (!profile.has_value())
            return false;
        using Profile = Codecs::H265::Profile;
        return first_is_one_of(*profile, Profile::Main, Profile::Main10);
    }
    default:
        return false;
    }
}

bool output_subtype_is_usable(GUID const& subtype)
{
    return subtype == MFVideoFormat_NV12 || subtype == MFVideoFormat_P010;
}

ComPtr<IMFDXGIBuffer> texture_buffer_of(IMFSample& sample)
{
    ComPtr<IMFMediaBuffer> buffer;
    ComPtr<IMFDXGIBuffer> texture_buffer;
    if (FAILED(sample.GetBufferByIndex(0, &buffer)) || FAILED(buffer.As(&texture_buffer)))
        return nullptr;
    return texture_buffer;
}

DecoderErrorOr<void> wait_for_texture_to_be_decoded(IMFDXGIBuffer& texture_buffer, HANDLE ready_event)
{
    ComPtr<IMFD3D12SynchronizationObjectCommands> synchronization;
    if (FAILED(texture_buffer.GetUnknown(MF_D3D12_SYNCHRONIZATION_OBJECT, IID_PPV_ARGS(&synchronization))))
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation did not say when its texture would be decoded"sv);
    if (FAILED(synchronization->SignalEventOnResourceReady(ready_event)))
        return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not wait for Media Foundation to decode a frame"sv);
    // Unbounded, like FFmpeg's own waits, so that a stalled device is recovered from by restarting the process.
    if (WaitForSingleObject(ready_event, INFINITE) != WAIT_OBJECT_0)
        return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not wait for Media Foundation to decode a frame"sv);
    return {};
}

DecoderErrorOr<void> wait_until_decoded(IMFSample& sample, HANDLE ready_event)
{
    // Software decoding produces its output synchronously from ProcessOutput.
    auto texture_buffer = texture_buffer_of(sample);
    if (!texture_buffer)
        return {};
    auto result = wait_for_texture_to_be_decoded(*texture_buffer.Get(), ready_event);
    // A removed device signals that every texture is ready, and fails anything else asked of it.
    D3D12VideoDevice::the()->end_process_if_removed();
    return result;
}

DecoderErrorOr<void> append_annex_b_nal_unit(ByteBuffer& buffer, ReadonlyBytes nal_unit)
{
    static constexpr Array<u8, 4> START_CODE { 0, 0, 0, 1 };
    DECODER_TRY_ALLOC(buffer.try_append(START_CODE.span()));
    DECODER_TRY_ALLOC(buffer.try_append(nal_unit));
    return {};
}

}

Optional<DecoderCapabilities> WindowsMediaFoundationVideoDecoder::capabilities(ParsedCodec const& codec, Mode mode)
{
    if (!input_subtype_for_codec(codec.codec_id()).has_value())
        return {};
    if (!profile_is_decodable(codec))
        return {};
    if (mode == Mode::Direct3D12 && !can_decode_into_textures(codec))
        return {};

    // Activating a transform to answer this costs enough that the answer is worth keeping.
    static NeverDestroyed<Mutex> support_mutex;
    static NeverDestroyed<HashMap<u32, bool>> support_by_codec;

    MutexLocker locker { *support_mutex };
    auto is_supported = support_by_codec->ensure(to_underlying(codec.codec_id()), [&] {
        return !create_transform(codec.codec_id()).is_error();
    });
    if (!is_supported)
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = mode == Mode::Direct3D12 };
}

DecoderErrorOr<NonnullOwnPtr<WindowsMediaFoundationVideoDecoder>> WindowsMediaFoundationVideoDecoder::try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data, Mode mode)
{
    auto transform = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) Transform));
    auto coded_size = coded_size_from_configuration(codec_id, codec_initialization_data);
    auto configured_codec = parse_configuration_record(codec_id, codec_initialization_data).value_or(ParsedCodec { codec_id });

    RefPtr<VideoSurfaceBudget> surface_budget;
    if (mode == Mode::Direct3D12) {
        auto texture_transform = [&] -> DecoderErrorOr<ComPtr<IMFTransform>> {
            if (!can_decode_into_textures(configured_codec))
                return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The Direct3D 12 device does not decode the stream"sv);
            if (codec_id == CodecID::H265 && !coded_size.has_value())
                return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The configuration names no HEVC picture size"sv);
            if (coded_size.has_value())
                TRY(refuse_size_that_cannot_be_decoded_into_textures(codec_id, coded_size.value()));
            transform->ready_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
            transform->decoder_thread_ready_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
            if (transform->ready_event == nullptr || transform->decoder_thread_ready_event == nullptr)
                return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not create an event to wait for decoding with"sv);
            // The transform keeps a reference to the device manager.
            auto device_manager = TRY(create_device_manager());
            return create_transform(codec_id, coded_size, device_manager.Get());
        }();
        // Whatever keeps a stream from being decoded into textures leaves it to the decoders tried after this one.
        if (texture_transform.is_error())
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Media Foundation cannot decode {} into textures: {}", codec_id, texture_transform.error().description());
        transform->transform = texture_transform.release_value();
        surface_budget = make_ref_counted<VideoSurfaceBudget>();
    } else {
        transform->transform = TRY(create_transform(codec_id, coded_size));
    }
    auto completion_queue = make<CompletionQueue>();

    auto frame_pool_result = VideoFramePool::create();
    if (frame_pool_result.is_error())
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to create a video frame pool: {}", frame_pool_result.release_error());

    // The tracker can only start following HDR metadata before it is given the configuration.
    auto format_tracker = TRY(Codecs::StreamFormatTracker::create(configured_codec, {}));
    format_tracker->follow_bitstream_metadata();
    TRY(format_tracker->apply_configuration(codec_initialization_data));

    auto* ready_event = transform->ready_event;
    auto decoder = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) WindowsMediaFoundationVideoDecoder(codec_id, move(transform), move(completion_queue), frame_pool_result.release_value(), move(format_tracker), move(surface_budget))));
    TRY(decoder->apply_codec_configuration(codec_initialization_data));
    // Some decoders refuse every output format until they have seen input, so this is retried when they ask.
    (void)decoder->negotiate_output_format();

    TRY(decoder->m_completion_queue->start("MFDecode"sv, [ready_event](DecodedOutput& output) -> DecoderErrorOr<DecodedOutput> {
        TRY(wait_until_decoded(*output.sample.Get(), ready_event));
        return move(output);
    }));
    return decoder;
}

WindowsMediaFoundationVideoDecoder::WindowsMediaFoundationVideoDecoder(CodecID codec_id, NonnullOwnPtr<Transform> transform, NonnullOwnPtr<CompletionQueue> completion_queue, NonnullRefPtr<VideoFramePool> frame_pool, NonnullOwnPtr<Codecs::StreamFormatTracker> format_tracker, RefPtr<VideoSurfaceBudget> surface_budget)
    : m_codec_id(codec_id)
    , m_transform(move(transform))
    , m_completion_queue(move(completion_queue))
    , m_frame_pool(move(frame_pool))
    , m_surface_budget(move(surface_budget))
    , m_format_tracker(move(format_tracker))
{
}

void WindowsMediaFoundationVideoDecoder::set_storage_freed_callback(Function<void()> callback)
{
    if (m_surface_budget)
        m_surface_budget->set_storage_freed_callback(move(callback));
    else
        m_frame_pool->set_slot_freed_callback(move(callback));
}

String WindowsMediaFoundationVideoDecoder::name() const
{
    if (m_surface_budget)
        return "Media Foundation (Direct3D 12)"_string;
    return "Media Foundation"_string;
}

WindowsMediaFoundationVideoDecoder::~WindowsMediaFoundationVideoDecoder()
{
    m_completion_queue->stop();
    discard_frames_once_decoded();

    if (m_transform->output_stream_info.has_value())
        m_transform->transform->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
    m_frame_pool->shed_storage();
}

DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::apply_codec_configuration(ReadonlyBytes configuration)
{
    if (configuration.is_empty())
        return {};

    m_annex_b_parameter_sets.clear();
    auto append_all = [&](auto const& nal_units) -> DecoderErrorOr<void> {
        for (auto nal_unit : nal_units)
            TRY(append_annex_b_nal_unit(m_annex_b_parameter_sets, nal_unit));
        return {};
    };

    switch (m_codec_id) {
    case CodecID::H264: {
        auto sets = Codecs::H264::parse_parameter_sets_from_configuration_record(configuration);
        if (!sets.has_value())
            return DecoderError::corrupted("Invalid H.264 configuration record"sv);
        m_nal_unit_length_size = sets->nal_unit_length_size;
        TRY(append_all(sets->sequence));
        TRY(append_all(sets->picture));
        return {};
    }
    case CodecID::H265: {
        auto sets = Codecs::H265::parse_parameter_sets_from_configuration_record(configuration);
        if (!sets.has_value())
            return DecoderError::corrupted("Invalid H.265 configuration record"sv);
        m_nal_unit_length_size = sets->nal_unit_length_size;
        TRY(append_all(sets->video));
        TRY(append_all(sets->sequence));
        TRY(append_all(sets->picture));
        return {};
    }
    default:
        VERIFY_NOT_REACHED();
    }
}

// The transform starts decoding a new size as soon as it is given the frame, before it asks for an output type that
// could be refused, so the sizes are checked on the way in.
DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::refuse_sizes_that_cannot_be_decoded_into_textures(DecoderErrorOr<bool> const& format_tracking) const
{
    if (m_codec_id != CodecID::H265)
        return {};
    // The transform may decode pictures whose size cannot be read here, so those are refused too.
    if (format_tracking.is_error())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not follow the format of the HEVC stream: {}", format_tracking.error().description());
    auto size = m_format_tracker->picture_size();
    if (!size.has_value())
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The HEVC stream names no picture size"sv);
    return refuse_size_that_cannot_be_decoded_into_textures(m_codec_id, size->to_type<u32>());
}

DecoderErrorOr<ByteBuffer> WindowsMediaFoundationVideoDecoder::annex_b_access_unit_for(CodedFrame const& coded_frame)
{
    ByteBuffer access_unit;
    if (coded_frame.is_keyframe())
        DECODER_TRY_ALLOC(access_unit.try_append(m_annex_b_parameter_sets));
    DECODER_TRY_ALLOC(access_unit.try_ensure_capacity(access_unit.size() + coded_frame.data().size()));

    Codecs::NALUnitIterator iterator { coded_frame.data(), m_nal_unit_length_size };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
        TRY(append_annex_b_nal_unit(access_unit, *nal_unit));
    if (iterator.has_error())
        return DecoderError::corrupted("Invalid NAL unit length"sv);
    return access_unit;
}

DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    if (m_draining)
        return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "Media Foundation decoder has been drained"sv);
    VERIFY(!m_transform->pending_input);

    if (auto configuration = coded_frame.new_codec_configuration(); configuration.has_value())
        TRY(apply_codec_configuration(configuration.value()));

    auto access_unit = TRY(annex_b_access_unit_for(coded_frame));
    // In software, a frame whose headers cannot all be read still goes to the transform, with the metadata that could be.
    auto format_tracking = m_format_tracker->apply_coded_frame(coded_frame);
    if (m_surface_budget)
        TRY(refuse_sizes_that_cannot_be_decoded_into_textures(format_tracking));
    auto const& high_dynamic_range_metadata = m_format_tracker->bitstream_metadata_tracker().metadata();

    auto changes_format = m_surface_budget && coded_frame.is_keyframe() && !format_tracking.is_error() && format_tracking.value();
    auto transform_holds_frames = !m_submitted_frames.is_empty();

    auto sample = TRY(create_input_sample(access_unit, coded_frame.presentation_timestamp(), coded_frame.duration()));
    auto sample_time = sample_time_from_duration(coded_frame.presentation_timestamp());
    if (coded_frame.is_keyframe())
        sample->SetUINT32(MFSampleExtension_CleanPoint, TRUE);
    if (m_next_input_is_discontinuous)
        sample->SetUINT32(MFSampleExtension_Discontinuity, TRUE);

    auto submitted_frame = SubmittedFrame { sample_time, coded_frame.presentation_timestamp(), coded_frame.duration(), intent, high_dynamic_range_metadata };
    auto insertion_index = m_submitted_frames.size();
    while (insertion_index > 0 && m_submitted_frames[insertion_index - 1].sample_time > sample_time)
        insertion_index--;
    DECODER_TRY_ALLOC(m_submitted_frames.try_insert(insertion_index, submitted_frame));

    if (m_surface_budget)
        m_completion_queue->wait_until_decodes_in_progress_are_fewer_than(changes_format ? 1 : MAXIMUM_FRAMES_DECODING);

    m_transform->pending_input = move(sample);
    if (changes_format && transform_holds_frames) {
        auto& transform = *m_transform->transform.Get();
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        m_transform->pending_input_awaits_drain = true;
    }
    TRY(give_pending_input_to_transform());
    m_next_input_is_discontinuous = false;

    // Frames start completing as soon as the transform hands them out.
    return collect_available_outputs();
}

DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::give_pending_input_to_transform()
{
    if (m_transform->pending_input_awaits_drain) {
        TRY(collect_available_outputs());
        if (m_transform->pending_input_awaits_drain)
            return {};
    }

    auto& transform = *m_transform->transform.Get();
    auto sample = m_transform->pending_input;
    auto result = transform.ProcessInput(0, sample.Get(), 0);
    if (result == MF_E_NOTACCEPTING) {
        // The transform takes no more input until the output it is holding has been taken.
        TRY(collect_available_outputs());
        result = transform.ProcessInput(0, sample.Get(), 0);
        if (result == MF_E_NOTACCEPTING && m_surface_budget && m_completion_queue->uncollected_count() >= MAXIMUM_WAITING_TEXTURES)
            return {};
    }
    m_transform->pending_input = nullptr;
    if (FAILED(result)) {
        if (m_surface_budget)
            D3D12VideoDevice::the()->end_process_if_removed();
        // Collecting output may have retired frames ahead of this one.
        LONGLONG sample_time = 0;
        sample->GetSampleTime(&sample_time);
        if (auto index = index_of_submitted_frame(sample_time); index.has_value())
            m_submitted_frames.remove(index.value());
        return DecoderError::format(DecoderErrorCategory::Corrupted, "Media Foundation decoder rejected a frame with result {:#x}", static_cast<u32>(result));
    }
    return {};
}

void WindowsMediaFoundationVideoDecoder::signal_end_of_stream()
{
    // Input is only left pending while outputs wait, and those are taken before the caller can run out of input.
    VERIFY(!m_transform->pending_input);
    auto& transform = *m_transform->transform.Get();
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
    transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
    m_draining = true;

    if (auto collected = collect_available_outputs(); collected.is_error())
        m_completion_queue->record_failure(collected.release_error());
}

DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::negotiate_output_format()
{
    auto& transform = *m_transform->transform.Get();
    auto output_type = TRY(set_first_acceptable_output_type(transform, output_subtype_is_usable, [&](IMFMediaType& type) {
        if (m_surface_budget)
            type.SetUINT32(MF_MT_D3D_RESOURCE_VERSION, MF_D3D12_RESOURCE);
    }));
    // The textures of the old format are not decoded into again.
    m_transform->surface_cache.clear();
    m_transform->textures_in_surface_cache.clear();
    GUID subtype = GUID_NULL;
    output_type->GetGUID(MF_MT_SUBTYPE, &subtype);

    OutputFormat format;
    format.subtype = subtype;
    format.bit_depth = subtype == MFVideoFormat_P010 ? 10 : 8;

    UINT32 width = 0;
    UINT32 height = 0;
    if (SUCCEEDED(MFGetAttributeSize(output_type.Get(), MF_MT_FRAME_SIZE, &width, &height)))
        format.frame_size = { width, height };
    format.aperture_size = format.frame_size;

    MFVideoArea aperture {};
    if (SUCCEEDED(output_type->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE, reinterpret_cast<UINT8*>(&aperture), sizeof(aperture), nullptr))) {
        auto offset_x = max(aperture.OffsetX.value, 0);
        auto offset_y = max(aperture.OffsetY.value, 0);
        auto aperture_width = min<u32>(aperture.Area.cx, format.frame_size.width() - min<u32>(offset_x, format.frame_size.width()));
        auto aperture_height = min<u32>(aperture.Area.cy, format.frame_size.height() - min<u32>(offset_y, format.frame_size.height()));
        format.aperture_offset = { static_cast<u32>(offset_x), static_cast<u32>(offset_y) };
        format.aperture_size = { aperture_width, aperture_height };
    }

    // A size that the checks on the way in missed is still refused before any of its frames go out.
    if (m_surface_budget)
        TRY(refuse_size_that_cannot_be_decoded_into_textures(m_codec_id, format.frame_size));

    UINT32 default_stride = 0;
    if (SUCCEEDED(output_type->GetUINT32(MF_MT_DEFAULT_STRIDE, &default_stride)))
        format.default_stride = static_cast<i32>(default_stride);

    auto stream_info = TRY(output_stream_info(transform));
    m_transform->output_format = format;

    // The HEVC decoder crashes if told that streaming begins before it has an output format.
    auto was_streaming = m_transform->output_stream_info.has_value();
    m_transform->output_stream_info = stream_info;
    if (!was_streaming) {
        if (FAILED(transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)) || FAILED(transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)))
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Media Foundation decoder refused to start streaming"sv);
    }
    return {};
}

DecoderErrorOr<void> WindowsMediaFoundationVideoDecoder::collect_available_outputs()
{
    while (true) {
        if (m_surface_budget && m_completion_queue->uncollected_count() >= MAXIMUM_WAITING_TEXTURES)
            return {};
        auto processed_output = process_output(*m_transform->transform.Get(), m_transform->output_stream_info);
        if (processed_output.is_error() && m_surface_budget)
            D3D12VideoDevice::the()->end_process_if_removed();
        auto output = TRY(move(processed_output));
        if (output.has<NeedsMoreInput>()) {
            if (m_transform->pending_input_awaits_drain)
                finish_draining_before_pending_input();
            // A draining transform that wants input has handed out everything it had.
            if (m_draining && !m_drained) {
                m_drained = true;
                m_completion_queue->enqueue_end_of_stream();
            }
            return {};
        }
        if (output.has<OutputTypeNeeded>()) {
            TRY(negotiate_output_format());
            continue;
        }

        auto sample = move(output.get<ComPtr<IMFSample>>());
        LONGLONG sample_time = 0;
        LONGLONG sample_duration = 0;
        sample->GetSampleTime(&sample_time);
        sample->GetSampleDuration(&sample_duration);

        auto submitted_frame_index = index_of_submitted_frame(sample_time);
        auto submitted_frame = SubmittedFrame {
            .sample_time = sample_time,
            .timestamp = duration_from_sample_time(sample_time),
            .duration = duration_from_sample_time(sample_duration),
        };
        if (submitted_frame_index.has_value())
            submitted_frame = m_submitted_frames[*submitted_frame_index];
        retire_submitted_frames_through(submitted_frame_index);
        if (submitted_frame.intent == DecodeIntent::Reference) {
            if (m_surface_budget)
                TRY(wait_until_decoded(*sample.Get(), m_transform->decoder_thread_ready_event));
            continue;
        }

        DecodedOutput decoded_output;
        decoded_output.sample = move(sample);
        decoded_output.format = m_transform->output_format;
        decoded_output.timestamp = submitted_frame.timestamp;
        decoded_output.duration = submitted_frame.duration;
        decoded_output.high_dynamic_range_metadata = submitted_frame.high_dynamic_range_metadata;
        m_completion_queue->enqueue(move(decoded_output));
    }
}

void WindowsMediaFoundationVideoDecoder::set_decode_completed_callback(Function<void(DecodeCompletion)> callback)
{
    m_completion_queue->set_decode_completed_callback(move(callback));
}

bool WindowsMediaFoundationVideoDecoder::has_any_decode_in_progress() const
{
    return m_completion_queue->has_any_decode_in_progress();
}

Optional<size_t> WindowsMediaFoundationVideoDecoder::index_of_submitted_frame(i64 sample_time) const
{
    for (size_t index = 0; index < m_submitted_frames.size(); index++) {
        if (m_submitted_frames[index].sample_time == sample_time)
            return index;
    }
    return {};
}

void WindowsMediaFoundationVideoDecoder::retire_submitted_frames_through(Optional<size_t> index)
{
    // Frames come out in presentation order, so any earlier one still waiting was dropped by the decoder.
    if (index.has_value())
        m_submitted_frames.remove(0, *index + 1);
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> WindowsMediaFoundationVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, [[maybe_unused]] Optional<AK::Duration> target)
{
    TRY(collect_available_outputs());
    if (m_transform->pending_input) {
        TRY(give_pending_input_to_transform());
        TRY(collect_available_outputs());
    }

    // Frames still being completed wake the caller when they come out, unless nothing else can arrive to do so: while
    // it drains, and while input is pending, when the caller is handed frames rather than asked for more input.
    auto wait_for_completion = m_draining || m_transform->pending_input;
    auto output = TRY(m_completion_queue->take_completed(wait_for_completion));

    // Only this thread takes outputs or flushes, so a frame that cannot go out yet can go back to the front.
    auto frame = m_surface_budget ? share_output_texture(output, container_color_metadata) : copy_output_into_frame_pool(output, container_color_metadata);
    if (frame.is_error())
        m_completion_queue->return_to_front(move(output));
    return frame;
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> WindowsMediaFoundationVideoDecoder::copy_output_into_frame_pool(DecodedOutput const& output, ColorMetadata const& container_color_metadata)
{
    auto const& format = output.format;
    auto subsampling = Subsampling::yuv420();
    auto size = format.aperture_size.to_type<int>();

    auto layout_result = frame_plane_layout(size, format.bit_depth, subsampling);
    if (layout_result.is_error())
        return DecoderError::format(DecoderErrorCategory::Invalid, "Failed to compute video frame plane layout: {}", layout_result.release_error());
    auto layout = layout_result.release_value();

    auto acquired_slot = m_frame_pool->try_acquire(layout.total_byte_count);
    if (!acquired_slot.has_value())
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video frame slot is held elsewhere"sv);

    ComPtr<IMFMediaBuffer> buffer;
    if (FAILED(output.sample->ConvertToContiguousBuffer(&buffer)))
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to read a Media Foundation output sample"sv);

    BYTE* scanline_zero = nullptr;
    LONG pitch = 0;
    DWORD buffer_length = 0;
    ComPtr<IMF2DBuffer> buffer_2d;
    bool locked_2d = SUCCEEDED(buffer.As(&buffer_2d)) && SUCCEEDED(buffer_2d->Lock2D(&scanline_zero, &pitch));
    if (!locked_2d) {
        if (FAILED(buffer->Lock(&scanline_zero, nullptr, &buffer_length)))
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to lock a Media Foundation output buffer"sv);
        auto component_size = format.bit_depth > 8 ? 2 : 1;
        pitch = format.default_stride != 0 ? format.default_stride : static_cast<LONG>(format.frame_size.width() * component_size);
    }
    ScopeGuard unlock_buffer = [&] {
        if (locked_2d)
            buffer_2d->Unlock2D();
        else
            buffer->Unlock();
    };

    if (pitch <= 0)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Bottom-up Media Foundation output is not supported"sv);

    // Each line holds one luma sample, or one interleaved pair of chroma samples, for every column.
    size_t const component_size = format.bit_depth > 8 ? 2 : 1;
    size_t const source_pitch = pitch;
    size_t const chroma_plane_offset = source_pitch * format.frame_size.height();
    auto const chroma_size = subsampling.subsampled_size(format.aperture_size);
    auto const chroma_offset = Gfx::Point<u32> { format.aperture_offset.x() / 2, format.aperture_offset.y() / 2 };
    size_t const required_length = chroma_plane_offset + source_pitch * (chroma_offset.y() + chroma_size.height());
    if (!locked_2d && buffer_length < required_length)
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Media Foundation output buffer is too small for its format"sv);

    auto bytes = acquired_slot->bytes;
    auto y_plane = bytes.slice(0, layout.y_size);
    auto u_plane = bytes.slice(layout.u_offset, layout.u_size);
    auto v_plane = bytes.slice(layout.v_offset, layout.v_size);

    // P010 keeps its 10 bits in the high end of each 16-bit sample, while our frames keep them in the low end.
    auto const sample_shift = format.bit_depth > 8 ? 16 - format.bit_depth : 0;
    auto copy_sample = [&](u8 const* source, u8* destination) {
        if (component_size == 1) {
            *destination = *source;
            return;
        }
        u16 value;
        memcpy(&value, source, sizeof(value));
        value >>= sample_shift;
        memcpy(destination, &value, sizeof(value));
    };

    auto const luma_line_size = format.aperture_size.width() * component_size;
    for (u32 row = 0; row < format.aperture_size.height(); row++) {
        auto const* source = scanline_zero + source_pitch * (format.aperture_offset.y() + row) + format.aperture_offset.x() * component_size;
        auto* destination = y_plane.offset_pointer(row * luma_line_size);
        if (sample_shift == 0) {
            memcpy(destination, source, luma_line_size);
            continue;
        }
        for (u32 column = 0; column < format.aperture_size.width(); column++)
            copy_sample(source + column * component_size, destination + column * component_size);
    }

    auto const chroma_line_size = chroma_size.width() * component_size;
    for (u32 row = 0; row < chroma_size.height(); row++) {
        auto const* source = scanline_zero + chroma_plane_offset + source_pitch * (chroma_offset.y() + row) + chroma_offset.x() * 2 * component_size;
        auto* u_destination = u_plane.offset_pointer(row * chroma_line_size);
        auto* v_destination = v_plane.offset_pointer(row * chroma_line_size);
        for (u32 column = 0; column < chroma_size.width(); column++) {
            copy_sample(source + (column * 2) * component_size, u_destination + column * component_size);
            copy_sample(source + (column * 2 + 1) * component_size, v_destination + column * component_size);
        }
    }

    auto color_metadata = container_color_metadata;
    color_metadata.adopt_specified_values(output.high_dynamic_range_metadata);
    return DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(output.timestamp, output.duration, format.aperture_size, format.bit_depth, subsampling, move(color_metadata), acquired_slot->storage, Optional<Gfx::AlphaType> {}));
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> WindowsMediaFoundationVideoDecoder::share_output_texture(DecodedOutput const& output, ColorMetadata const& container_color_metadata)
{
    auto const& format = output.format;
    // A consumer samples a surface from its top-left corner, out to the frame's size.
    if (!format.aperture_offset.is_zero())
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation output with an offset aperture cannot be shown from its texture"sv);

    auto texture_buffer = texture_buffer_of(*output.sample.Get());
    if (!texture_buffer)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation decoded into memory rather than into a texture"sv);
    ComPtr<ID3D12Resource> texture;
    if (FAILED(texture_buffer->GetResource(IID_PPV_ARGS(&texture))))
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation decoded into a texture that is not a Direct3D 12 resource"sv);
    UINT subresource_index = 0;
    if (FAILED(texture_buffer->GetSubresourceIndex(&subresource_index)) || subresource_index != 0)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Media Foundation decoded into a texture array, which cannot be shared"sv);

    auto surface = TRY(m_transform->surface_cache.surface_for(reinterpret_cast<FlatPtr>(texture.Get()), [&] -> DecoderErrorOr<NonnullRefPtr<VideoSurface>> {
        auto surface = D3D12VideoDevice::the()->share_texture(*texture.Get());
        if (surface.is_error()) {
            D3D12VideoDevice::the()->end_process_if_removed();
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not share a decoded texture: {}", surface.error());
        }
        m_transform->textures_in_surface_cache.append({ texture });
        return surface.release_value();
    }));

    auto storage = m_surface_budget->try_hold(move(surface), make_ref_counted<DecodedSampleContents>(output.sample));
    if (!storage)
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video surface the decoder may hand out is held elsewhere"sv);

    auto color_metadata = container_color_metadata;
    color_metadata.adopt_specified_values(output.high_dynamic_range_metadata);
    return make_ref_counted<VideoFrame>(output.timestamp, output.duration, format.aperture_size, format.bit_depth, Subsampling::yuv420(), move(color_metadata), storage.release_nonnull(), Optional<Gfx::AlphaType> {});
}

void WindowsMediaFoundationVideoDecoder::flush()
{
    discard_frames_once_decoded();
    flush_transform();
    m_transform->pending_input = nullptr;
    m_transform->pending_input_awaits_drain = false;
    m_submitted_frames.clear();
    m_format_tracker->bitstream_metadata_tracker().forget_stream();
    m_draining = false;
    m_drained = false;
}

void WindowsMediaFoundationVideoDecoder::flush_transform()
{
    m_transform->transform->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    // The transform may replace its textures after a flush, and the old ones are not decoded into again.
    m_transform->surface_cache.clear();
    m_transform->textures_in_surface_cache.clear();
    m_next_input_is_discontinuous = true;
}

void WindowsMediaFoundationVideoDecoder::discard_frames_once_decoded()
{
    auto discarded = m_completion_queue->discard_all();
    if (!m_surface_budget)
        return;

    auto* ready_event = m_transform->decoder_thread_ready_event;
    m_completion_queue->wait_until_decodes_in_progress_are_fewer_than(1);
    for (auto& output : discarded)
        (void)wait_until_decoded(*output.sample.Get(), ready_event);
    if (!m_transform->output_stream_info.has_value())
        return;

    auto& transform = *m_transform->transform.Get();
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
    transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
    while (true) {
        auto processed_output = process_output(transform, m_transform->output_stream_info);
        if (processed_output.is_error())
            return;
        auto output = processed_output.release_value();
        if (output.has<NeedsMoreInput>())
            return;
        if (output.has<OutputTypeNeeded>()) {
            if (negotiate_output_format().is_error())
                return;
            continue;
        }
        (void)wait_until_decoded(*output.get<ComPtr<IMFSample>>().Get(), ready_event);
    }
}

void WindowsMediaFoundationVideoDecoder::finish_draining_before_pending_input()
{
    m_completion_queue->wait_until_decodes_in_progress_are_fewer_than(1);
    flush_transform();
    m_transform->pending_input->SetUINT32(MFSampleExtension_Discontinuity, TRUE);
    m_next_input_is_discontinuous = false;
    m_transform->pending_input_awaits_drain = false;
}

}
