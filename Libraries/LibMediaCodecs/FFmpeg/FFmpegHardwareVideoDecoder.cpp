/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>

namespace FFMPEG_ABI_NAMESPACE {

static char const* decoder_name_for(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP9:
        return "vp9";
    case CodecID::AV1:
        return "av1";
    case CodecID::H264:
        return "h264";
    case CodecID::H265:
        return "hevc";
    default:
        return nullptr;
    }
}

AVCodec const* hardware_capable_decoder(FFmpegFunctions const& functions, CodecID codec_id, AVHWDeviceType device_type)
{
    auto const* name = decoder_name_for(codec_id);
    if (name == nullptr)
        return nullptr;
    auto const* codec = functions.avcodec_find_decoder_by_name(name);
    if (codec == nullptr)
        return nullptr;
    for (int index = 0;; index++) {
        auto const* config = functions.avcodec_get_hw_config(codec, index);
        if (config == nullptr)
            return nullptr;
        if (config->device_type == device_type && (config->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX) != 0)
            return codec;
    }
}

AVHWFramesContext& frames_context_of(AVFrame const& frame)
{
    return *reinterpret_cast<AVHWFramesContext*>(frame.hw_frames_ctx->data);
}

u8 bit_depth_of(AVHWFramesContext const& frames_context)
{
    return frames_context.sw_format == AV_PIX_FMT_P010 ? 10 : 8;
}

bool library_matches_these_headers(FFmpegFunctions const& functions)
{
    if (AV_VERSION_MAJOR(functions.avcodec_version()) != LIBAVCODEC_VERSION_MAJOR || AV_VERSION_MAJOR(functions.avutil_version()) != LIBAVUTIL_VERSION_MAJOR)
        return false;

    auto* codec_context = functions.avcodec_alloc_context3(nullptr);
    if (codec_context == nullptr)
        return false;
    auto negotiates_formats_where_expected = codec_context->get_format == functions.avcodec_default_get_format;
    functions.avcodec_free_context(&codec_context);
    return negotiates_formats_where_expected;
}

DecoderErrorOr<AVBufferRef*> shared_device_context(FFmpegFunctions const& functions, AVHWDeviceType device_type, StringView acceleration_name, Function<void(AVHWDeviceContext&)> const& describe_device)
{
    struct SharedDeviceContext {
        FFmpegFunctions const* functions { nullptr };
        AVHWDeviceType device_type { AV_HWDEVICE_TYPE_NONE };
        AVBufferRef* reference { nullptr };
    };
    static NeverDestroyed<Mutex> mutex;
    static NeverDestroyed<Vector<SharedDeviceContext>> shared_device_contexts;

    MutexLocker locker { *mutex };
    for (auto const& shared_device_context : *shared_device_contexts) {
        if (shared_device_context.functions == &functions && shared_device_context.device_type == device_type)
            return shared_device_context.reference;
    }

    auto* reference = functions.av_hwdevice_ctx_alloc(device_type);
    if (reference == nullptr)
        return DecoderError::format(DecoderErrorCategory::Memory, "Could not allocate an FFmpeg {} device context", acceleration_name);
    ArmedScopeGuard free_reference = [&] { functions.av_buffer_unref(&reference); };

    describe_device(*reinterpret_cast<AVHWDeviceContext*>(reference->data));
    if (functions.av_hwdevice_ctx_init(reference) < 0)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg could not use the {} device", acceleration_name);

    shared_device_contexts->append({ &functions, device_type, reference });
    free_reference.disarm();
    return reference;
}

}
