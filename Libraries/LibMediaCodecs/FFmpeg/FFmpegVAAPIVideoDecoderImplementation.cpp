/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Random.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderSession.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoderBackend.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoderImplementation.h>

// A build against another FFmpeg release's headers has already included this inside its namespace.
extern "C" {
#include <libavutil/hwcontext_vaapi.h>
}

namespace FFMPEG_ABI_NAMESPACE {

namespace {

// The decoders using one FFmpeg share one device context around the process's display, which lives as long as it
// does. A context only works with the FFmpeg that made it, so each FFmpeg gets its own.
DecoderErrorOr<AVBufferRef*> device_context_for(FFmpegFunctions const& functions, VAAPIDisplay& display)
{
    return shared_device_context(functions, AV_HWDEVICE_TYPE_VAAPI, "VA-API"sv, [&](AVHWDeviceContext& device_context) {
        static_cast<AVVAAPIDeviceContext*>(device_context.hwctx)->display = display.display();
    });
}

u32 surface_id_of(AVFrame const& frame)
{
    return static_cast<u32>(reinterpret_cast<uintptr_t>(frame.data[3]));
}

}

Optional<DecoderCapabilities> FFmpegVAAPIVideoDecoderImplementation::capabilities(FFmpegFunctions const& functions, ParsedCodec const& codec)
{
    auto* display = VAAPIDisplay::the();
    if (display == nullptr)
        return {};
    if (hardware_capable_decoder(functions, codec.codec_id(), AV_HWDEVICE_TYPE_VAAPI) == nullptr)
        return {};
    if (!display->decodes(codec))
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = true };
}

DecoderErrorOr<NonnullOwnPtr<FFmpegVAAPIVideoDecoderImplementation>> FFmpegVAAPIVideoDecoderImplementation::try_create(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    auto* display = VAAPIDisplay::the();
    if (display == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No VA-API display can decode video in this process"sv);
    // The checks that depend on the stream's profile use the one its configuration names, if it has one.
    auto codec = parse_configuration_record(codec_id, codec_initialization_data).value_or(ParsedCodec { codec_id });
    if (!capabilities(functions, codec).has_value())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "The VA-API driver cannot decode codec {} with this FFmpeg", codec_id);

    auto* device_context = TRY(device_context_for(functions, *display));
    auto codec_configuration = DECODER_TRY_ALLOC(FixedArray<u8>::create(codec_initialization_data));
    auto decoder = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegVAAPIVideoDecoderImplementation(functions, *display, codec_id, device_context, move(codec_configuration))));
    TRY(decoder->initialize("VAAPIDecode"sv));
    return decoder;
}

FFmpegVAAPIVideoDecoderImplementation::FFmpegVAAPIVideoDecoderImplementation(FFmpegFunctions const& functions, VAAPIDisplay& display, CodecID codec_id, AVBufferRef* device_context, FixedArray<u8> codec_configuration)
    : FFmpegHardwareVideoDecoder(functions, "VA-API"sv, AV_HWDEVICE_TYPE_VAAPI, AV_PIX_FMT_VAAPI, codec_id, device_context, move(codec_configuration))
    , m_display(display)
{
}

FFmpegVAAPIVideoDecoderImplementation::~FFmpegVAAPIVideoDecoderImplementation()
{
    stop_completion_thread();
}

DecoderErrorOr<void> FFmpegVAAPIVideoDecoderImplementation::configure_frames_context(AVHWFramesContext& frames_context)
{
    // Before FFmpeg 7.1, the pool only has room for the frames FFmpeg itself holds, so it also makes room for the ones
    // that are decoding, waiting to be taken, or held.
    if (frames_context.initial_pool_size > 0)
        frames_context.initial_pool_size += MAX_FRAMES_DECODING + 2 + VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT;
    return {};
}

DecoderErrorOr<FFmpegVAAPIVideoDecoderImplementation::DecodedOutput> FFmpegVAAPIVideoDecoderImplementation::complete_frame(DecodingFrame& decoding_frame)
{
    auto& frame = *decoding_frame.frame;
    auto surface_id = surface_id_of(frame);

    // The driver may still be decoding into the surface, which must be finished before another device reads it.
    if (auto result = m_display.wait_for_surface(surface_id); result.is_error())
        return DecoderError::format(DecoderErrorCategory::Corrupted, "Could not finish decoding a frame: {}", result.error());

    // The surface is exported once, however many frames are decoded into it. A surface that cannot be exported, such as
    // one that NVIDIA's driver exports a buffer per plane of, leaves the stream to another decoder.
    auto surface = TRY(cached_surface_for_frame(frame, surface_id, [&] -> DecoderErrorOr<NonnullRefPtr<VideoSurface>> {
        auto dma_buf = m_display.export_surface(surface_id);
        if (dma_buf.is_error())
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not export a decoded surface: {}", dma_buf.error());
        auto surface = VideoSurface::create_from_dma_buf(get_random<u64>(), dma_buf.release_value());
        if (surface.is_error())
            return DecoderError::format(DecoderErrorCategory::Memory, "Could not create a surface for a decoded image: {}", surface.error());
        return surface.release_value();
    }));

    return output_holding_frame(decoding_frame, move(surface));
}

namespace {

class FFmpegVAAPIHardwareDecoderSession final : public FFmpegHardwareDecoderSessionImplementation {
public:
    AK_ALLOC_WITH_KMALLOC;

    static DecoderErrorOr<NonnullOwnPtr<FFmpegVAAPIHardwareDecoderSession>> try_create(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes configuration)
    {
        auto* display = VAAPIDisplay::the();
        if (display == nullptr)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No VA-API display can decode video in this process"sv);
        auto* device_context = TRY(device_context_for(functions, *display));
        auto session = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegVAAPIHardwareDecoderSession(functions, *display, codec_id, device_context)));
        TRY(session->initialize(configuration));
        return session;
    }

private:
    // VA-API queues decodes without limit, so this matches how far FFmpeg's Vulkan decoding runs ahead.
    static constexpr size_t MAX_FRAMES_DECODING = 2;

    FFmpegVAAPIHardwareDecoderSession(FFmpegFunctions const& functions, VAAPIDisplay& display, CodecID codec_id, AVBufferRef* device_context)
        : FFmpegHardwareDecoderSessionImplementation(functions, "VA-API"sv, AV_HWDEVICE_TYPE_VAAPI, AV_PIX_FMT_VAAPI, codec_id, device_context)
        , m_display(display)
    {
    }

    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext& frames_context) override
    {
        // Before FFmpeg 7.1, the pool only has room for the frames FFmpeg itself holds, so it also makes room for the ones
        // that are decoding, waiting to be taken, or held.
        if (frames_context.initial_pool_size > 0)
            frames_context.initial_pool_size += MAX_FRAMES_DECODING + 2 + VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT;
        return {};
    }

    virtual size_t maximum_frames_decoding() const override { return MAX_FRAMES_DECODING; }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareCompletedFrame> complete_frame(FFmpegHardwareFrame& hardware_frame, u64) override
    {
        auto const& frame = frame_of(hardware_frame);
        auto surface_id = surface_id_of(frame);

        // The driver may still be decoding into the surface, which must be finished before another device reads it.
        if (auto result = m_display.wait_for_surface(surface_id); result.is_error())
            return DecoderError::format(DecoderErrorCategory::Corrupted, "Could not finish decoding a frame: {}", result.error());

        return completed_frame(frame, surface_id);
    }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareSurface> export_frame(FFmpegHardwareFrame const& hardware_frame) override
    {
        // The surface is exported once, however many frames are decoded into it. A surface that cannot be exported, such as
        // one that NVIDIA's driver exports a buffer per plane of, leaves the stream to another decoder.
        auto dma_buf = m_display.export_surface(surface_id_of(frame_of(hardware_frame)));
        if (dma_buf.is_error())
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not export a decoded surface: {}", dma_buf.error());
        return dma_buf_surface(get_random<u64>(), dma_buf.release_value());
    }

    VAAPIDisplay& m_display;
};

class VAAPIHardwareDecoderBackend final : public FFmpegHardwareDecoderBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit VAAPIHardwareDecoderBackend(FFmpegFunctions const& functions)
        : m_functions(functions)
    {
    }

    virtual bool has_decoder(CodecID codec_id) const override
    {
        return hardware_capable_decoder(m_functions, codec_id, AV_HWDEVICE_TYPE_VAAPI) != nullptr;
    }

    virtual bool library_is_bundled() const override { return m_functions.is_bundled(); }
    virtual u32 library_version() const override { return m_functions.avcodec_version(); }

    virtual DecoderErrorOr<NonnullOwnPtr<FFmpegHardwareDecoderSession>> create_session(CodecID codec_id, ReadonlyBytes configuration) const override
    {
        return NonnullOwnPtr<FFmpegHardwareDecoderSession> { TRY(FFmpegVAAPIHardwareDecoderSession::try_create(m_functions, codec_id, configuration)) };
    }

private:
    FFmpegFunctions const& m_functions;
};

class Backend final : public HardwareVideoDecoderBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit Backend(FFmpegFunctions const& functions)
        : m_functions(functions)
    {
    }

    virtual Optional<DecoderCapabilities> capabilities(ParsedCodec const& codec) const override
    {
        return FFmpegVAAPIVideoDecoderImplementation::capabilities(m_functions, codec);
    }

    virtual DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data) const override
    {
        return NonnullOwnPtr<VideoDecoder> { TRY(FFmpegVAAPIVideoDecoderImplementation::try_create(m_functions, codec_id, codec_initialization_data)) };
    }

private:
    FFmpegFunctions const& m_functions;
};

}

#ifdef LADYBIRD_SYSTEM_FFMPEG_NAMESPACE

}

namespace Media::FFmpeg {

template<>
HardwareVideoDecoderBackend const* vaapi_video_decoder_backend_for_library<LIBAVCODEC_VERSION_MAJOR>(void* library_handle)
{
    using namespace FFMPEG_ABI_NAMESPACE;
    static HardwareVideoDecoderBackend const* backend = [&]() -> HardwareVideoDecoderBackend const* {
        auto const* functions = FFMPEG_ABI_NAMESPACE::FFmpegFunctions::resolved_from_library(library_handle);
        if (functions == nullptr || !library_matches_these_headers(*functions))
            return nullptr;
        return new (nothrow) Backend(*functions);
    }();
    return backend;
}

template<>
FFmpegHardwareDecoderBackend const* vaapi_hardware_decoder_backend_for_library<LIBAVCODEC_VERSION_MAJOR>(void* library_handle)
{
    using namespace FFMPEG_ABI_NAMESPACE;
    static FFmpegHardwareDecoderBackend const* backend = [&]() -> FFmpegHardwareDecoderBackend const* {
        auto const* functions = FFMPEG_ABI_NAMESPACE::FFmpegFunctions::resolved_from_library(library_handle);
        if (functions == nullptr || !library_matches_these_headers(*functions))
            return nullptr;
        return new (nothrow) VAAPIHardwareDecoderBackend(*functions);
    }();
    return backend;
}

#else

HardwareVideoDecoderBackend const& vaapi_video_decoder_backend_for_bundled_ffmpeg()
{
    static NeverDestroyed<Backend> backend { FFmpegFunctions::bundled() };
    return *backend;
}

HardwareVideoDecoderBackend const* vaapi_video_decoder_backend_for_system_ffmpeg(FFmpegFunctions const& functions)
{
    static HardwareVideoDecoderBackend const* backend = [&]() -> HardwareVideoDecoderBackend const* {
        if (!library_matches_these_headers(functions))
            return nullptr;
        return new (nothrow) Backend(functions);
    }();
    return backend;
}

FFmpegHardwareDecoderBackend const& vaapi_hardware_decoder_backend_for_bundled_ffmpeg()
{
    static NeverDestroyed<VAAPIHardwareDecoderBackend> backend { FFmpegFunctions::bundled() };
    return *backend;
}

FFmpegHardwareDecoderBackend const* vaapi_hardware_decoder_backend_for_system_ffmpeg(FFmpegFunctions const& functions)
{
    static FFmpegHardwareDecoderBackend const* backend = [&]() -> FFmpegHardwareDecoderBackend const* {
        if (!library_matches_these_headers(functions))
            return nullptr;
        return new (nothrow) VAAPIHardwareDecoderBackend(functions);
    }();
    return backend;
}

#endif

}
