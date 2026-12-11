/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_WINDOWS)

#    include <AK/FixedArray.h>
#    include <AK/NumericLimits.h>
#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/Codecs/H265.h>
#    include <LibMediaCodecs/DecodeCompletionQueue.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#    include <LibMediaCodecs/FFmpeg/VideoFramesAwaitingOutput.h>
#    include <LibMediaCodecs/VideoDecoder.h>
#    include <LibMediaCodecs/VideoFramePool.h>
#    include <LibMediaCodecs/VideoSurface.h>
#    include <LibMediaCodecs/VideoSurfaceCache.h>

namespace FFMPEG_ABI_NAMESPACE {

// The FFmpeg decoder for the codec, if it can decode through the device type.
AVCodec const* hardware_capable_decoder(FFmpegFunctions const&, CodecID, AVHWDeviceType);
AVHWFramesContext& frames_context_of(AVFrame const&);
u8 bit_depth_of(AVHWFramesContext const&);
// Whether the library lays out the structs that hardware decoding uses as the headers this was compiled against do.
bool library_matches_these_headers(FFmpegFunctions const&);
// The decoders of an acceleration share one device context around the process's device for each FFmpeg, since a context
// only works with the FFmpeg that made it. The first decoder to ask describes the device, and the context lives as long
// as the process does.
DecoderErrorOr<AVBufferRef*> shared_device_context(FFmpegFunctions const&, AVHWDeviceType, StringView acceleration_name, Function<void(AVHWDeviceContext&)> const& describe_device);

// Keeps a decoded frame out of FFmpeg's pool, so that it is not decoded over while it is held anywhere.
class HardwareFrameContents final : public VideoSurfaceContents {
public:
    HardwareFrameContents(FFmpegFunctions const& functions, AVFrame* frame)
        : m_functions(functions)
        , m_frame(frame)
    {
    }

    virtual ~HardwareFrameContents() override;

private:
    FFmpegFunctions const& m_functions;
    AVFrame* m_frame { nullptr };
};

// Decodes through one of FFmpeg's hardware accelerations into surfaces that another device reads. The device decodes
// asynchronously, so a thread of the decoder's own waits for each frame to finish and hands it out. Each acceleration
// prepares the frames it decodes into, and finishes and exports each frame.
class FFmpegHardwareVideoDecoder : public VideoDecoder {
public:
    virtual ~FFmpegHardwareVideoDecoder() override;

    virtual void set_storage_freed_callback(Function<void()> callback) override { m_surface_budget->set_storage_freed_callback(move(callback)); }
    virtual void set_decode_completed_callback(Function<void(DecodeCompletion)>) override;
    virtual bool has_any_decode_in_progress() const override;

    virtual bool restricts_to_base_layer() const override { return m_base_layer_restriction.has_value(); }
    virtual DecoderErrorOr<void> receive_coded_data(CodedFrame const&, DecodeIntent) override;
    virtual void signal_end_of_stream() override;
    virtual DecoderErrorOr<NonnullRefPtr<VideoFrame>> take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {}) override;
    virtual void flush() override;
    virtual String name() const override { return m_name; }

protected:
    struct DecodingFrame {
        // None marks the end of the stream, after the last frame.
        AVFrame* frame { nullptr };
        VideoFramesAwaitingOutput::Frame timing;
        // The codec context that decoded the frame can be replaced before the frame goes out.
        CodingIndependentCodePoints cicp;
        // What the acceleration noted about the frame when FFmpeg handed it out.
        u64 completion_value { 0 };
    };

    struct DecodedOutput {
        NonnullRefPtr<VideoSurface> surface;
        // Holds the decoded pixels until the frame they go out in is released.
        NonnullRefPtr<VideoSurfaceContents> contents;
        VideoFramesAwaitingOutput::Frame timing;
        Gfx::Size<u32> size;
        u8 bit_depth { 0 };
        CodingIndependentCodePoints cicp;
    };

    FFmpegHardwareVideoDecoder(FFmpegFunctions const&, StringView acceleration_name, AVHWDeviceType, AVPixelFormat, CodecID, AVBufferRef* device_context, FixedArray<u8> codec_configuration);

    // Opens the codec and starts the completion thread, once the acceleration is constructed.
    DecoderErrorOr<void> initialize(StringView completion_thread_name);
    // Each acceleration stops the thread before anything it uses is destroyed.
    void stop_completion_thread();

    FFmpegFunctions const& functions() const { return m_functions; }
    CodecID codec_id() const { return m_codec_id; }

    virtual void configure_codec_context(AVCodecContext&) { }
    // The frames context is described for the stream and decodes to NV12 or P010, and is initialized after this.
    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext&) = 0;
    // The decoder takes no coded data while this many frames are decoding.
    virtual size_t maximum_frames_decoding() const { return NumericLimits<size_t>::max(); }
    virtual u64 completion_value_of(AVFrame const&) const { return 0; }
    // Runs on the completion thread. The frame stays the decoding frame's to free unless this takes it.
    virtual DecoderErrorOr<DecodedOutput> complete_frame(DecodingFrame&) = 0;

    // Takes the decoding frame's frame, to be held until the output's frame is released.
    DecodedOutput output_holding_frame(DecodingFrame&, NonnullRefPtr<VideoSurface>);

    // Only the completion thread calls this. A frames context recycles its surfaces, so each one's export is kept by its
    // key and reused when the surface comes back.
    DecoderErrorOr<NonnullRefPtr<VideoSurface>> cached_surface_for_frame(AVFrame const&, u64 key, Function<DecoderErrorOr<NonnullRefPtr<VideoSurface>>()> const& create);

private:
    enum class EndOfStreamIsFinal : u8 {
        Yes,
        No,
    };

    DecoderErrorOr<AVCodecContext*> create_codec_context();
    DecoderErrorOr<void> replace_codec_context();
    static AVPixelFormat negotiate_pixel_format(AVCodecContext*, AVPixelFormat const*);
    static int get_buffer(AVCodecContext*, AVFrame*, int flags);
    DecoderErrorOr<void> create_frames_context(AVCodecContext&);

    DecoderErrorOr<void> decode_coded_frame(CodedFrame const&, u64 key);
    DecoderErrorOr<void> receive_decoded_frames(EndOfStreamIsFinal = EndOfStreamIsFinal::Yes);
    void free_decoding_frames(Vector<DecodingFrame>);

    FFmpegFunctions const& m_functions;
    StringView m_acceleration_name;
    AVHWDeviceType m_device_type;
    AVPixelFormat m_pixel_format;
    CodecID m_codec_id;
    String m_name;
    // The process keeps the device context alive.
    AVBufferRef* m_device_context { nullptr };
    AVCodecContext* m_codec_context { nullptr };
    AVPacket* m_packet { nullptr };
    AVFrame* m_received_frame { nullptr };
    NonnullRefPtr<VideoSurfaceBudget> m_surface_budget { make_ref_counted<VideoSurfaceBudget>() };

    // Only the caller's thread uses these.
    VideoFramesAwaitingOutput m_frames_awaiting_output;
    // Set for an H.265 stream.
    Optional<Codecs::H265::BaseLayerRestriction> m_base_layer_restriction;
    Optional<DecoderError> m_pixel_format_error;
    // Replacing the codec context starts it from the latest configuration the stream has carried.
    FixedArray<u8> m_codec_configuration;
    // A second negotiation would make FFmpeg tear down the acceleration's session while the frames it decoded are still
    // in use, so a context that would negotiate again is replaced instead.
    bool m_codec_context_has_negotiated { false };
    bool m_codec_context_must_be_replaced { false };
    // A refused negotiation drops the codec context's own reference to its frames, so this one keeps them alive until
    // the context's pictures are freed.
    AVBufferRef* m_codec_frames_context { nullptr };
    bool m_received_end_of_stream { false };

    DecodeCompletionQueue<DecodingFrame, DecodedOutput> m_completion_queue;

    // Only the completion thread uses these. The context is referenced so that a new one can't take its address.
    AVBufferRef* m_frames_context_of_surfaces { nullptr };
    VideoSurfaceCache m_surface_cache;
};

}

#endif
