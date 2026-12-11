/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/FFmpeg/FFmpegDecoderShim.h>

namespace Media::FFmpeg {

class FFmpegHardwareDecoderBackend;
class FFmpegHardwareDecoderSession;
class FFmpegHardwareFrame;

}

// Decoding through FFmpeg's hardware accelerations, with FFmpeg's structs, the devices and the libraries kept on this
// side. Libraries/LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_hardware_decoder_shim.rs declares the same structures and
// functions.

extern "C" {

enum class LadybirdMediaFFmpegHardwareAcceleration : u8 {
    D3D12VA,
    VAAPI,
    Vulkan,
};

enum class LadybirdMediaFFmpegHardwareLibrary : u8 {
    Bundled,
    System,
};

struct LadybirdMediaFFmpegHardwareResult {
    LadybirdMediaFFmpegStatus status;
    Media::DecoderErrorCategory category;
    // The FFmpeg error code of a status that stands for one.
    i32 error_code;
    // The description of a Failed result, which ladybird_media_ffmpeg_hardware_result_release() frees.
    u8* description;
    size_t description_length;
};

// A frame that a session took from FFmpeg, and what was noted about it then.
struct LadybirdMediaFFmpegHardwareDecodingFrame {
    // Freed by ladybird_media_ffmpeg_hardware_frame_release().
    Media::FFmpeg::FFmpegHardwareFrame* frame;
    // What the codec context says of the stream, as H.273 code points.
    Media::ColorPrimaries color_primaries;
    Media::TransferCharacteristics transfer_characteristics;
    Media::MatrixCoefficients matrix_coefficients;
    Media::VideoFullRangeFlag video_full_range_flag;
    // What the acceleration noted about the frame when FFmpeg handed it out.
    u64 completion_value;
};

enum class LadybirdMediaFFmpegHardwareSurfaceKind : u8 {
    Direct3D12Texture,
    DmaBuf,
};

struct LadybirdMediaFFmpegHardwareSurface {
    LadybirdMediaFFmpegHardwareSurfaceKind kind;
    // The ID3D12Resource of a Direct3D12Texture, which lives as long as the frame.
    void* texture;
    // The image of a DmaBuf. Its file descriptors are the caller's, which closes them.
    u64 id;
    i32 width;
    i32 height;
    u64 modifier;
    u32 drm_format;
    u32 object_count;
    i32 objects[4];
    u32 plane_count;
    LadybirdMediaDmaBufPlane planes[4];
};

struct LadybirdMediaFFmpegHardwareCompletedFrame {
    // Names the surface that the frame was decoded into, among those of the frame's frames context.
    u64 surface_key;
    u32 width;
    u32 height;
    u8 bit_depth;
    // Set when the frame was copied into an image that goes out in its place, which is held until this is freed by
    // ladybird_media_ffmpeg_hardware_frame_release(). The frame itself is then no longer needed.
    Media::FFmpeg::FFmpegHardwareFrame* copy;
    // The surface of the copy's image.
    LadybirdMediaFFmpegHardwareSurface copy_surface;
};

// Null unless this build decodes through the acceleration with the library, and the process has loaded the library.
MEDIACODECS_API Media::FFmpeg::FFmpegHardwareDecoderBackend const* ladybird_media_ffmpeg_hardware_backend(LadybirdMediaFFmpegHardwareAcceleration, LadybirdMediaFFmpegHardwareLibrary);
// Whether the library has a decoder for the codec that can decode through the acceleration.
MEDIACODECS_API bool ladybird_media_ffmpeg_hardware_backend_has_decoder(Media::FFmpeg::FFmpegHardwareDecoderBackend const*, Media::CodecID);
MEDIACODECS_API bool ladybird_media_ffmpeg_hardware_backend_library_is_bundled(Media::FFmpeg::FFmpegHardwareDecoderBackend const*);
// The version of libavcodec, with its major in the bits above the lowest 16.
MEDIACODECS_API u32 ladybird_media_ffmpeg_hardware_backend_library_version(Media::FFmpeg::FFmpegHardwareDecoderBackend const*);

MEDIACODECS_API void ladybird_media_ffmpeg_hardware_result_release(LadybirdMediaFFmpegHardwareResult*);

// Opens a codec context that decodes through the acceleration, starting from the configuration.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_create(Media::FFmpeg::FFmpegHardwareDecoderBackend const*, Media::CodecID, LadybirdMediaBytes configuration, Media::FFmpeg::FFmpegHardwareDecoderSession**);
MEDIACODECS_API void ladybird_media_ffmpeg_hardware_session_destroy(Media::FFmpeg::FFmpegHardwareDecoderSession*);
// The session takes no coded data while this many frames are decoding.
MEDIACODECS_API size_t ladybird_media_ffmpeg_hardware_session_maximum_frames_decoding(Media::FFmpeg::FFmpegHardwareDecoderSession const*);

// The functions from here to ladybird_media_ffmpeg_hardware_session_flush() are called on one thread at a time.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_send_packet(Media::FFmpeg::FFmpegHardwareDecoderSession*, LadybirdMediaFFmpegPacket const*);
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_send_end_of_stream(Media::FFmpeg::FFmpegHardwareDecoderSession*);
// A frame that is received is held until it is discarded or taken.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_receive_frame(Media::FFmpeg::FFmpegHardwareDecoderSession*, i64* presentation_timestamp);
MEDIACODECS_API void ladybird_media_ffmpeg_hardware_session_discard_received_frame(Media::FFmpeg::FFmpegHardwareDecoderSession*);
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_take_received_frame(Media::FFmpeg::FFmpegHardwareDecoderSession*, LadybirdMediaFFmpegHardwareDecodingFrame*);
// Set once the codec context would negotiate its format again, or would decode a frame larger than its surfaces.
MEDIACODECS_API bool ladybird_media_ffmpeg_hardware_session_codec_context_must_be_replaced(Media::FFmpeg::FFmpegHardwareDecoderSession const*);
// Fails with the reason that the codec context could not negotiate a format that decodes through the acceleration.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_pixel_format_error(Media::FFmpeg::FFmpegHardwareDecoderSession const*);
// Opens the codec context that ladybird_media_ffmpeg_hardware_session_replace_codec_context() puts in place of the
// current one.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_create_replacement_codec_context(Media::FFmpeg::FFmpegHardwareDecoderSession*, LadybirdMediaBytes configuration);
// Every frame that the current codec context decoded must have finished decoding.
MEDIACODECS_API void ladybird_media_ffmpeg_hardware_session_replace_codec_context(Media::FFmpeg::FFmpegHardwareDecoderSession*);
MEDIACODECS_API void ladybird_media_ffmpeg_hardware_session_flush(Media::FFmpeg::FFmpegHardwareDecoderSession*);

// The functions from here to ladybird_media_ffmpeg_hardware_session_export_frame() are called on one thread, which may
// be another than the one above.
// Waits for the frame to finish decoding, which must happen before another device reads it.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_complete_frame(Media::FFmpeg::FFmpegHardwareDecoderSession*, Media::FFmpeg::FFmpegHardwareFrame*, u64 completion_value, LadybirdMediaFFmpegHardwareCompletedFrame*);
// Sets whether the frame comes from another frames context than the frame before it, whose surface keys then no longer
// name surfaces. The frames context is kept, so that a new one cannot take its place.
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_use_frames_context_of(Media::FFmpeg::FFmpegHardwareDecoderSession*, Media::FFmpeg::FFmpegHardwareFrame const*, bool* frames_context_changed);
MEDIACODECS_API LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_export_frame(Media::FFmpeg::FFmpegHardwareDecoderSession*, Media::FFmpeg::FFmpegHardwareFrame const*, LadybirdMediaFFmpegHardwareSurface*);

// Callable from any thread.
MEDIACODECS_API void ladybird_media_ffmpeg_hardware_frame_release(Media::FFmpeg::FFmpegHardwareFrame*);

// The VA-API profiles that decode to the 4:2:0 formats that export.
enum class LadybirdMediaVAAPIProfile : u8 {
    VP9Profile0,
    VP9Profile2,
    AV1Profile0,
    H264ConstrainedBaseline,
    H264Main,
    H264High,
    HEVCMain,
    HEVCMain10,
};

// Whether the process has created its VA-API display.
MEDIACODECS_API bool ladybird_media_vaapi_display_exists();
// Whether the process's VA-API display decodes the profile into 4:2:0 surfaces of the bit depth.
MEDIACODECS_API bool ladybird_media_vaapi_display_decodes_profile(LadybirdMediaVAAPIProfile, u8 bit_depth);
// Creates the process's VA-API display on the render node of the first of the machine's Vulkan devices that it can be
// created on, unless there is one, for the unit tests of the decoders. Returns whether the process has a display.
MEDIACODECS_API bool ladybird_media_vaapi_display_create_for_testing();

// Whether the process has created its Vulkan device for decoding video.
MEDIACODECS_API bool ladybird_media_vulkan_video_device_exists();
// Whether the process's Vulkan device decodes the codec's 4:2:0 profile, as the codec's bitstream numbers it, at the bit
// depth through a library of the libavcodec version. Unless asked not to, this also checks that the decoded images can
// be exported.
MEDIACODECS_API bool ladybird_media_vulkan_video_device_decodes(Media::CodecID, u8 profile, u8 bit_depth, u32 library_version, bool checks_exportable_format);
// Creates the process's Vulkan device for decoding video on the first of the machine's Vulkan devices that it can be
// created on, unless there is one, for the unit tests of the decoders. Returns whether the process has a device.
MEDIACODECS_API bool ladybird_media_vulkan_video_device_create_for_testing();
}
