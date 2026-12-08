/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>
#include <AK/Types.h>
#include <LibGfx/Color.h>
#include <LibMediaCodecs/DecoderFFI.h>

#if defined(AK_OS_MACOS)
#    include <IOSurface/IOSurfaceRef.h>
#endif

// A video frame that Rust holds, as C++ draws it. Services/Compositor/Rust/src/video_frame_ffi.rs defines the
// functions and declares the same structures.

extern "C" {

// A libmedia_rust VideoFrame. A pointer to one that Rust hands over carries one reference.
struct LadybirdMediaRustVideoFrame;

#if defined(AK_OS_LINUX)
struct LadybirdMediaVideoFrameDmaBufPlaneView {
    u32 object_index { 0 };
    u32 offset { 0 };
    u32 pitch { 0 };
};
#endif

// Where the pixels of a frame are, or those of its attached alpha. Everything is borrowed from the frame.
struct LadybirdMediaVideoFramePixelsView {
    // The buffer's file descriptor, or its HANDLE on Windows. It is -1 for pixels in a surface.
    intptr_t shared_memory { -1 };
    u64 shared_memory_size { 0 };
    // The buffer as this process has it mapped, which is null unless another process sent the frame.
    u8 const* mapping { nullptr };
    size_t mapping_size { 0 };

    // The rest is zero for pixels in a buffer.
    u64 surface_id { 0 };
    i32 surface_width { 0 };
    i32 surface_height { 0 };
#if defined(AK_OS_MACOS)
    IOSurfaceRef io_surface { nullptr };
#elif defined(AK_OS_LINUX)
    static constexpr size_t MAXIMUM_DMA_BUF_PLANE_COUNT = 4;
    u32 drm_format { 0 };
    u32 dma_buf_object_count { 0 };
    u32 dma_buf_plane_count { 0 };
    u64 drm_modifier { 0 };
    // File descriptors.
    int dma_buf_objects[MAXIMUM_DMA_BUF_PLANE_COUNT] { -1, -1, -1, -1 };
    LadybirdMediaVideoFrameDmaBufPlaneView dma_buf_planes[MAXIMUM_DMA_BUF_PLANE_COUNT];
#elif defined(AK_OS_WINDOWS)
    // The NT handle that a Direct3D 12 texture is shared through.
    void* shared_texture { nullptr };
    u8 shared_texture_bit_depth { 0 };
#endif
};

struct LadybirdMediaVideoFrameView {
    u64 id { 0 };
    // Tells the frames one peer sent apart from every other peer's in this process, and is 0 for frames decoded here.
    u64 sender_id { 0 };
    LadybirdMediaDuration timestamp;
    LadybirdMediaDuration duration;
    u32 width { 0 };
    u32 height { 0 };
    LadybirdMediaColorMetadata color_metadata;
    u8 bit_depth { 0 };
    bool subsampling_x { false };
    bool subsampling_y { false };
    bool has_alpha_type { false };
    Gfx::AlphaType alpha_type { Gfx::AlphaType::Premultiplied };
    bool has_attached_alpha { false };
    u8 attached_alpha_bit_depth { 0 };
    LadybirdMediaVideoFramePixelsView pixels;
    // Unset unless the frame has attached alpha.
    LadybirdMediaVideoFramePixelsView attached_alpha_pixels;
};

static_assert(offsetof(LadybirdMediaVideoFramePixelsView, shared_memory_size) == 8);
static_assert(offsetof(LadybirdMediaVideoFramePixelsView, mapping) == 16);
static_assert(offsetof(LadybirdMediaVideoFramePixelsView, mapping_size) == 24);
static_assert(offsetof(LadybirdMediaVideoFramePixelsView, surface_id) == 32);
static_assert(offsetof(LadybirdMediaVideoFramePixelsView, surface_width) == 40);
static_assert(offsetof(LadybirdMediaVideoFramePixelsView, surface_height) == 44);
#if defined(AK_OS_MACOS)
static_assert(sizeof(LadybirdMediaVideoFramePixelsView) == 56);
#elif defined(AK_OS_LINUX)
static_assert(sizeof(LadybirdMediaVideoFramePixelsView) == 136);
#elif defined(AK_OS_WINDOWS)
static_assert(sizeof(LadybirdMediaVideoFramePixelsView) == 64);
#endif
static_assert(offsetof(LadybirdMediaVideoFrameView, timestamp) == 16);
static_assert(offsetof(LadybirdMediaVideoFrameView, width) == 48);
static_assert(offsetof(LadybirdMediaVideoFrameView, color_metadata) == 56);
static_assert(offsetof(LadybirdMediaVideoFrameView, bit_depth) == 112);
static_assert(offsetof(LadybirdMediaVideoFrameView, attached_alpha_bit_depth) == 118);
static_assert(offsetof(LadybirdMediaVideoFrameView, pixels) == 120);
static_assert(sizeof(LadybirdMediaVideoFrameView) == 120 + 2 * sizeof(LadybirdMediaVideoFramePixelsView));

// Makes a frame in a new buffer of zeroed samples, which is mapped as the buffer of a frame from another process is.
// Answers the frame with one reference, or null if there can be no such frame.
LadybirdMediaRustVideoFrame const* ladybird_media_rust_video_frame_create_in_new_buffer(i32 width, i32 height, u8 bit_depth, bool subsampling_x, bool subsampling_y, u64 sender_id);

// These may be called on any thread.
void ladybird_media_rust_video_frame_retain(LadybirdMediaRustVideoFrame const*);
void ladybird_media_rust_video_frame_release(LadybirdMediaRustVideoFrame const*);
// What the view borrows lives until the last reference to the frame is released.
void ladybird_media_rust_video_frame_view(LadybirdMediaRustVideoFrame const*, LadybirdMediaVideoFrameView*);
}
