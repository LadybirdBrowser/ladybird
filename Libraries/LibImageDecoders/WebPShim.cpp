/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibImageDecoders/RustFFI.h>
#include <webp/decode.h>
#include <webp/demux.h>

// The functions that Libraries/LibImageDecoders/Rust/src/webp.rs decodes WebPs with.

namespace ImageDecoders::FFI {

extern "C" bool ladybird_webp_describe(ReadonlyBytes data, WebPDescription* description)
{
    WebPBitstreamFeatures features {};
    if (WebPGetFeatures(data.data(), data.size(), &features) != VP8_STATUS_OK)
        return false;
    description->size = { features.width, features.height };
    description->has_alpha = features.has_alpha;
    description->has_animation = features.has_animation;

    // NB: A still image whose container is damaged can still be decoded.
    WebPData webp_data { .bytes = data.data(), .size = data.size() };
    auto* demuxer = WebPDemux(&webp_data);
    if (!demuxer)
        return !features.has_animation;
    ScopeGuard delete_demuxer { [&] { WebPDemuxDelete(demuxer); } };

    description->frame_count = WebPDemuxGetI(demuxer, WEBP_FF_FRAME_COUNT);
    description->loop_count = features.has_animation ? WebPDemuxGetI(demuxer, WEBP_FF_LOOP_COUNT) : 0;
    if (WebPDemuxGetI(demuxer, WEBP_FF_FORMAT_FLAGS) & ICCP_FLAG) {
        WebPChunkIterator iterator {};
        if (WebPDemuxGetChunk(demuxer, "ICCP", 1, &iterator)) {
            description->icc_profile = { iterator.chunk.bytes, iterator.chunk.size };
            WebPDemuxReleaseChunkIterator(&iterator);
        }
    }
    return true;
}

extern "C" size_t ladybird_webp_read_frame_durations(ReadonlyBytes data, Span<u32> durations_in_milliseconds)
{
    WebPData webp_data { .bytes = data.data(), .size = data.size() };
    auto* demuxer = WebPDemux(&webp_data);
    if (!demuxer)
        return 0;
    ScopeGuard delete_demuxer { [&] { WebPDemuxDelete(demuxer); } };

    size_t frame_count = 0;
    WebPIterator iterator {};
    if (WebPDemuxGetFrame(demuxer, 1, &iterator)) {
        do {
            if (frame_count < durations_in_milliseconds.size())
                durations_in_milliseconds[frame_count] = iterator.duration;
            ++frame_count;
        } while (WebPDemuxNextFrame(&iterator));
        WebPDemuxReleaseIterator(&iterator);
    }
    return frame_count;
}

extern "C" bool ladybird_webp_decode(ReadonlyBytes data, Gfx::IntSize size, Bytes pixels, size_t pitch)
{
    WebPDecoderConfig config;
    if (!WebPInitDecoderConfig(&config) || WebPGetFeatures(data.data(), data.size(), &config.input) != VP8_STATUS_OK)
        return false;
    if (size.width() != config.input.width || size.height() != config.input.height) {
        config.options.use_scaling = 1;
        config.options.scaled_width = size.width();
        config.options.scaled_height = size.height();
    }
    config.output.colorspace = MODE_BGRA;
    config.output.is_external_memory = 1;
    config.output.u.RGBA.rgba = pixels.data();
    config.output.u.RGBA.stride = static_cast<int>(pitch);
    config.output.u.RGBA.size = pixels.size();
    auto status = WebPDecode(data.data(), data.size(), &config);
    WebPFreeDecBuffer(&config.output);
    return status == VP8_STATUS_OK;
}

extern "C" void* ladybird_webp_open_animation(ReadonlyBytes data, Gfx::IntSize size)
{
    WebPAnimDecoderOptions options {};
    WebPAnimDecoderOptionsInit(&options);
    options.color_mode = MODE_BGRA;
    options.use_threads = 1;
    WebPData webp_data { .bytes = data.data(), .size = data.size() };
    auto* decoder = WebPAnimDecoderNew(&webp_data, &options);
    if (!decoder)
        return nullptr;
    WebPAnimInfo info {};
    if (!WebPAnimDecoderGetInfo(decoder, &info) || info.canvas_width != static_cast<u32>(size.width()) || info.canvas_height != static_cast<u32>(size.height())) {
        WebPAnimDecoderDelete(decoder);
        return nullptr;
    }
    return decoder;
}

extern "C" void ladybird_webp_close_animation(void* decoder)
{
    WebPAnimDecoderDelete(static_cast<WebPAnimDecoder*>(decoder));
}

extern "C" Pixel const* ladybird_webp_decode_next_frame(void* opaque_decoder)
{
    auto* decoder = static_cast<WebPAnimDecoder*>(opaque_decoder);
    u8* pixels = nullptr;
    int timestamp = 0;
    if (!WebPAnimDecoderHasMoreFrames(decoder) || !WebPAnimDecoderGetNext(decoder, &pixels, &timestamp))
        return nullptr;
    return reinterpret_cast<Pixel const*>(pixels);
}

}
