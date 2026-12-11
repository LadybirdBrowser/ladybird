/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/NumericLimits.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h>

namespace Media::FFmpeg {

// A frame that FFmpeg decoded, kept out of FFmpeg's pool for as long as this lives.
class FFmpegHardwareFrame {
public:
    virtual ~FFmpegHardwareFrame() = default;
};

// The part of a hardware video decoder that reaches into FFmpeg's structs, as compiled against one libavcodec major
// version's headers.
class FFmpegHardwareDecoderSession {
public:
    virtual ~FFmpegHardwareDecoderSession() = default;

    virtual size_t maximum_frames_decoding() const = 0;

    // A shim failure is an error, and FFmpeg's result is returned otherwise.
    virtual DecoderErrorOr<int> send_packet(LadybirdMediaFFmpegPacket const&) = 0;
    virtual int send_end_of_stream() = 0;
    virtual int receive_frame(i64& presentation_timestamp) = 0;
    virtual void discard_received_frame() = 0;
    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareDecodingFrame> take_received_frame() = 0;
    virtual bool codec_context_must_be_replaced() const = 0;
    virtual Optional<DecoderError> const& pixel_format_error() const = 0;
    virtual DecoderErrorOr<void> create_replacement_codec_context(ReadonlyBytes configuration) = 0;
    virtual void replace_codec_context() = 0;
    virtual void flush() = 0;

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareCompletedFrame> complete_frame(FFmpegHardwareFrame&, u64 completion_value) = 0;
    virtual DecoderErrorOr<void> use_frames_context_of(FFmpegHardwareFrame const&, bool& frames_context_changed) = 0;
    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareSurface> export_frame(FFmpegHardwareFrame const&) = 0;
};

// A hardware acceleration as compiled against one libavcodec major version's headers, decoding with one library of
// that version.
class FFmpegHardwareDecoderBackend {
public:
    virtual ~FFmpegHardwareDecoderBackend() = default;

    virtual bool has_decoder(CodecID) const = 0;
    virtual bool library_is_bundled() const = 0;
    virtual u32 library_version() const = 0;
    virtual DecoderErrorOr<NonnullOwnPtr<FFmpegHardwareDecoderSession>> create_session(CodecID, ReadonlyBytes configuration) const = 0;
};

}

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_WINDOWS)

#    include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#    ifdef USE_VULKAN_DMABUF_IMAGES
#        include <LibGfx/LinuxDmaBufHandle.h>
#    endif

namespace FFMPEG_ABI_NAMESPACE {

class FFmpegHardwareFrameImplementation final : public FFmpegHardwareFrame {
public:
    AK_ALLOC_WITH_KMALLOC;

    FFmpegHardwareFrameImplementation(FFmpegFunctions const& functions, AVFrame* frame)
        : m_functions(functions)
        , m_frame(frame)
    {
    }

    virtual ~FFmpegHardwareFrameImplementation() override;

    AVFrame const& frame() const { return *m_frame; }

private:
    FFmpegFunctions const& m_functions;
    AVFrame* m_frame { nullptr };
};

// Each acceleration prepares the frames it decodes into, and finishes and exports each frame.
class FFmpegHardwareDecoderSessionImplementation : public FFmpegHardwareDecoderSession {
public:
    virtual ~FFmpegHardwareDecoderSessionImplementation() override;

    virtual size_t maximum_frames_decoding() const override { return NumericLimits<size_t>::max(); }

    virtual DecoderErrorOr<int> send_packet(LadybirdMediaFFmpegPacket const&) override;
    virtual int send_end_of_stream() override;
    virtual int receive_frame(i64& presentation_timestamp) override;
    virtual void discard_received_frame() override;
    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareDecodingFrame> take_received_frame() override;
    virtual bool codec_context_must_be_replaced() const override { return m_codec_context_must_be_replaced; }
    virtual Optional<DecoderError> const& pixel_format_error() const override { return m_pixel_format_error; }
    virtual DecoderErrorOr<void> create_replacement_codec_context(ReadonlyBytes configuration) override;
    virtual void replace_codec_context() override;
    virtual void flush() override;

    virtual DecoderErrorOr<void> use_frames_context_of(FFmpegHardwareFrame const&, bool& frames_context_changed) override;

protected:
    FFmpegHardwareDecoderSessionImplementation(FFmpegFunctions const&, StringView acceleration_name, AVHWDeviceType, AVPixelFormat, CodecID, AVBufferRef* device_context);

    // Opens the codec, once the acceleration is constructed.
    DecoderErrorOr<void> initialize(ReadonlyBytes configuration);

    FFmpegFunctions const& functions() const { return m_functions; }
    CodecID codec_id() const { return m_codec_id; }

    virtual void configure_codec_context(AVCodecContext&) { }
    // The frames context is described for the stream and decodes to NV12 or P010, and is initialized after this.
    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext&) = 0;
    virtual u64 completion_value_of(AVFrame const&) const { return 0; }

    static AVFrame const& frame_of(FFmpegHardwareFrame const&);
    // What the completed frame is handed out with.
    static LadybirdMediaFFmpegHardwareCompletedFrame completed_frame(AVFrame const&, u64 surface_key);
#    ifdef USE_VULKAN_DMABUF_IMAGES
    static LadybirdMediaFFmpegHardwareSurface dma_buf_surface(u64 id, Gfx::LinuxDmaBufHandle);
#    endif

private:
    DecoderErrorOr<AVCodecContext*> create_codec_context(ReadonlyBytes configuration);
    static AVPixelFormat negotiate_pixel_format(AVCodecContext*, AVPixelFormat const*);
    static int get_buffer(AVCodecContext*, AVFrame*, int flags);
    DecoderErrorOr<void> create_frames_context(AVCodecContext&);

    FFmpegFunctions const& m_functions;
    StringView m_acceleration_name;
    AVHWDeviceType m_device_type;
    AVPixelFormat m_pixel_format;
    CodecID m_codec_id;
    // The process keeps the device context alive.
    AVBufferRef* m_device_context { nullptr };
    AVCodecContext* m_codec_context { nullptr };
    AVCodecContext* m_replacement_codec_context { nullptr };
    AVPacket* m_packet { nullptr };
    AVFrame* m_received_frame { nullptr };

    // Only the caller's thread uses these.
    Optional<DecoderError> m_pixel_format_error;
    // A second negotiation would make FFmpeg tear down the acceleration's session while the frames it decoded are still
    // in use, so a context that would negotiate again is replaced instead.
    bool m_codec_context_has_negotiated { false };
    bool m_codec_context_must_be_replaced { false };
    // A refused negotiation drops the codec context's own reference to its frames, so this one keeps them alive until
    // the context's pictures are freed.
    AVBufferRef* m_codec_frames_context { nullptr };

    // Only the completion thread uses this. The context is referenced so that a new one can't take its address.
    AVBufferRef* m_frames_context_of_surfaces { nullptr };
};

}

#endif
