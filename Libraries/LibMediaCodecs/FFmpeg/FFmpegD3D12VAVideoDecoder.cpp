/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderSession.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

#include <AK/Windows.h>
#include <d3d12.h>

extern "C" {
#include <libavutil/hwcontext_d3d12va.h>
}

namespace Media::FFmpeg {

namespace {

DecoderErrorOr<AVBufferRef*> device_context_for(FFmpegFunctions const& functions, D3D12VideoDevice& device)
{
    return shared_device_context(functions, AV_HWDEVICE_TYPE_D3D12VA, "D3D12VA"sv, [&](AVHWDeviceContext& device_context) {
        auto& d3d12_device_context = *static_cast<AVD3D12VADeviceContext*>(device_context.hwctx);
        d3d12_device_context.device = device.device();
        // FFmpeg releases the context's video device when the context is freed, but not the device it was handed.
        device.video_device()->AddRef();
        d3d12_device_context.video_device = device.video_device();
    });
}

bool may_decode(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP9:
        return PlatformFeatures::ProcessFeatures::the().is_enabled(PlatformFeatures::Feature::D3D12VideoBundledFFmpegVP9);
    case CodecID::AV1:
        return PlatformFeatures::ProcessFeatures::the().is_enabled(PlatformFeatures::Feature::D3D12VideoBundledFFmpegAV1);
    default:
        return false;
    }
}

AVD3D12VAFrame const& d3d12_frame_of(AVFrame const& frame)
{
    return *reinterpret_cast<AVD3D12VAFrame const*>(frame.data[0]);
}

class FFmpegD3D12VAVideoDecoderImplementation final : public FFmpegHardwareVideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static DecoderErrorOr<NonnullOwnPtr<FFmpegD3D12VAVideoDecoderImplementation>> try_create(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes codec_initialization_data)
    {
        auto* device_context = TRY(device_context_for(functions, *D3D12VideoDevice::the()));
        auto codec_configuration = DECODER_TRY_ALLOC(FixedArray<u8>::create(codec_initialization_data));
        auto decoder = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegD3D12VAVideoDecoderImplementation(functions, codec_id, device_context, move(codec_configuration))));
        TRY(decoder->initialize("D3D12VADecode"sv));
        return decoder;
    }

    virtual ~FFmpegD3D12VAVideoDecoderImplementation() override
    {
        stop_completion_thread();
    }

private:
    // FFmpeg submits decodes without waiting on any, so this matches how far its Vulkan decoding runs ahead.
    static constexpr size_t MAX_FRAMES_DECODING = 2;

    FFmpegD3D12VAVideoDecoderImplementation(FFmpegFunctions const& functions, CodecID codec_id, AVBufferRef* device_context, FixedArray<u8> codec_configuration)
        : FFmpegHardwareVideoDecoder(functions, "D3D12VA"sv, AV_HWDEVICE_TYPE_D3D12VA, AV_PIX_FMT_D3D12, codec_id, device_context, move(codec_configuration))
    {
    }

    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext& frames_context) override
    {
        // A pool of a set size is one texture array, and a single frame of an array cannot be sampled. An unsized pool
        // allocates a separate texture for each frame.
        frames_context.initial_pool_size = 0;
        // FFmpeg sizes the textures as the picture, but an NV12 or P010 texture must have an even width and height.
        frames_context.width = static_cast<int>(align_up_to(frames_context.width, 2));
        frames_context.height = static_cast<int>(align_up_to(frames_context.height, 2));
        // Only a texture in a shared heap has a handle that another process can open it through.
        auto& d3d12_frames_context = *static_cast<AVD3D12VAFramesContext*>(frames_context.hwctx);
        d3d12_frames_context.heap_flags |= D3D12_HEAP_FLAG_SHARED;
        return {};
    }

    virtual size_t maximum_frames_decoding() const override { return MAX_FRAMES_DECODING; }

    virtual u64 completion_value_of(AVFrame const& frame) const override
    {
        return d3d12_frame_of(frame).sync_ctx.fence_value;
    }

    virtual DecoderErrorOr<DecodedOutput> complete_frame(DecodingFrame& decoding_frame) override
    {
        auto& frame = *decoding_frame.frame;
        auto const& d3d12_frame = d3d12_frame_of(frame);
        if (d3d12_frame.subresource_index != 0)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "FFmpeg decoded into a texture array, which cannot be shared"sv);

        // The device may still be decoding into the texture, which must be finished before another device reads it.
        // Without an event, the fence blocks until it reaches the value. This is unbounded, like FFmpeg's own waits, so
        // that a stalled device is recovered from by restarting the process. A removed device completes every fence,
        // and fails the wait if it was removed before it.
        auto waited = d3d12_frame.sync_ctx.fence->SetEventOnCompletion(decoding_frame.completion_value, nullptr);
        D3D12VideoDevice::the()->end_process_if_removed();
        if (FAILED(waited))
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not finish decoding a frame"sv);

        auto* texture = d3d12_frame.texture;
        auto surface = TRY(cached_surface_for_frame(frame, reinterpret_cast<FlatPtr>(texture), [&] -> DecoderErrorOr<NonnullRefPtr<VideoSurface>> {
            auto surface = D3D12VideoDevice::the()->share_texture(*texture);
            if (surface.is_error())
                return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not share a decoded texture: {}", surface.error());
            return surface.release_value();
        }));
        return output_holding_frame(decoding_frame, move(surface));
    }
};

class FFmpegD3D12VAHardwareDecoderSession final : public FFmpegHardwareDecoderSessionImplementation {
public:
    AK_ALLOC_WITH_KMALLOC;

    static DecoderErrorOr<NonnullOwnPtr<FFmpegD3D12VAHardwareDecoderSession>> try_create(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes configuration)
    {
        auto* device_context = TRY(device_context_for(functions, *D3D12VideoDevice::the()));
        auto session = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegD3D12VAHardwareDecoderSession(functions, codec_id, device_context)));
        TRY(session->initialize(configuration));
        return session;
    }

private:
    // FFmpeg submits decodes without waiting on any, so this matches how far its Vulkan decoding runs ahead.
    static constexpr size_t MAX_FRAMES_DECODING = 2;

    FFmpegD3D12VAHardwareDecoderSession(FFmpegFunctions const& functions, CodecID codec_id, AVBufferRef* device_context)
        : FFmpegHardwareDecoderSessionImplementation(functions, "D3D12VA"sv, AV_HWDEVICE_TYPE_D3D12VA, AV_PIX_FMT_D3D12, codec_id, device_context)
    {
    }

    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext& frames_context) override
    {
        // A pool of a set size is one texture array, and a single frame of an array cannot be sampled. An unsized pool
        // allocates a separate texture for each frame.
        frames_context.initial_pool_size = 0;
        // FFmpeg sizes the textures as the picture, but an NV12 or P010 texture must have an even width and height.
        frames_context.width = static_cast<int>(align_up_to(frames_context.width, 2));
        frames_context.height = static_cast<int>(align_up_to(frames_context.height, 2));
        // Only a texture in a shared heap has a handle that another process can open it through.
        auto& d3d12_frames_context = *static_cast<AVD3D12VAFramesContext*>(frames_context.hwctx);
        d3d12_frames_context.heap_flags |= D3D12_HEAP_FLAG_SHARED;
        return {};
    }

    virtual size_t maximum_frames_decoding() const override { return MAX_FRAMES_DECODING; }

    virtual u64 completion_value_of(AVFrame const& frame) const override
    {
        return d3d12_frame_of(frame).sync_ctx.fence_value;
    }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareCompletedFrame> complete_frame(FFmpegHardwareFrame& hardware_frame, u64 completion_value) override
    {
        auto const& frame = frame_of(hardware_frame);
        auto const& d3d12_frame = d3d12_frame_of(frame);
        if (d3d12_frame.subresource_index != 0)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "FFmpeg decoded into a texture array, which cannot be shared"sv);

        // The device may still be decoding into the texture, which must be finished before another device reads it.
        // Without an event, the fence blocks until it reaches the value. This is unbounded, like FFmpeg's own waits, so
        // that a stalled device is recovered from by restarting the process. A removed device completes every fence,
        // and fails the wait if it was removed before it.
        auto waited = d3d12_frame.sync_ctx.fence->SetEventOnCompletion(completion_value, nullptr);
        D3D12VideoDevice::the()->end_process_if_removed();
        if (FAILED(waited))
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not finish decoding a frame"sv);

        return completed_frame(frame, reinterpret_cast<FlatPtr>(d3d12_frame.texture));
    }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareSurface> export_frame(FFmpegHardwareFrame const& hardware_frame) override
    {
        return LadybirdMediaFFmpegHardwareSurface {
            .kind = LadybirdMediaFFmpegHardwareSurfaceKind::Direct3D12Texture,
            .texture = d3d12_frame_of(frame_of(hardware_frame)).texture,
        };
    }
};

class D3D12VAHardwareDecoderBackend final : public FFmpegHardwareDecoderBackend {
public:
    virtual bool has_decoder(CodecID codec_id) const override
    {
        return hardware_capable_decoder(FFmpegFunctions::bundled(), codec_id, AV_HWDEVICE_TYPE_D3D12VA) != nullptr;
    }

    virtual bool library_is_bundled() const override { return FFmpegFunctions::bundled().is_bundled(); }
    virtual u32 library_version() const override { return FFmpegFunctions::bundled().avcodec_version(); }

    virtual DecoderErrorOr<NonnullOwnPtr<FFmpegHardwareDecoderSession>> create_session(CodecID codec_id, ReadonlyBytes configuration) const override
    {
        return NonnullOwnPtr<FFmpegHardwareDecoderSession> { TRY(FFmpegD3D12VAHardwareDecoderSession::try_create(FFmpegFunctions::bundled(), codec_id, configuration)) };
    }
};

}

FFmpegHardwareDecoderBackend const& d3d12va_hardware_decoder_backend()
{
    static NeverDestroyed<D3D12VAHardwareDecoderBackend> backend;
    return *backend;
}

Optional<DecoderCapabilities> FFmpegD3D12VAVideoDecoder::capabilities(ParsedCodec const& codec)
{
    // A process with no device has not necessarily set its features up either.
    auto* device = D3D12VideoDevice::the();
    if (device == nullptr)
        return {};
    if (!may_decode(codec.codec_id()))
        return {};
    if (hardware_capable_decoder(FFmpegFunctions::bundled(), codec.codec_id(), AV_HWDEVICE_TYPE_D3D12VA) == nullptr)
        return {};
    device->end_process_if_removed();
    if (!device->decodes(codec))
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = true };
}

DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> FFmpegD3D12VAVideoDecoder::try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    // The checks that depend on the stream's profile use the one its configuration names, if it has one.
    auto codec = parse_configuration_record(codec_id, codec_initialization_data).value_or(ParsedCodec { codec_id });
    if (!capabilities(codec).has_value())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "The GPU cannot decode codec {} through D3D12VA", codec_id);
    return NonnullOwnPtr<VideoDecoder> { TRY(FFmpegD3D12VAVideoDecoderImplementation::try_create(FFmpegFunctions::bundled(), codec_id, codec_initialization_data)) };
}

}
