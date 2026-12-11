/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <Compositor/RustVideoFrame.h>
#include <LibGfx/Color.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Subsampling.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibGfx/LinuxDmaBufHandle.h>
#endif

namespace Compositor {

// A video frame as the C++ that draws it sees it. What the view points to is borrowed from whoever holds the frame.
using VideoFrameView = LadybirdMediaVideoFrameView;
// The pixels of a frame, or those of its attached alpha.
using VideoFramePixelsView = LadybirdMediaVideoFramePixelsView;

AK::Duration timestamp_of(VideoFrameView const&);
Gfx::IntSize size_of(VideoFrameView const&);
Media::Subsampling subsampling_of(VideoFrameView const&);
Media::ColorMetadata color_metadata_of(VideoFrameView const&);
Media::CodingIndependentCodePoints cicp_of(VideoFrameView const&);
// How the frame's alpha relates to its colour. A frame without one is opaque.
Optional<Gfx::AlphaType> alpha_type_of(VideoFrameView const&);
// The alpha type of a frame whose alpha is a plane of the pixels that hold its color.
Optional<Gfx::AlphaType> alpha_type_in_storage_of(VideoFrameView const&);

bool pixels_are_in_surface(VideoFramePixelsView const&);
bool pixels_are_in_buffer(VideoFramePixelsView const&);

#ifdef USE_VULKAN_DMABUF_IMAGES
ErrorOr<Gfx::LinuxDmaBufHandle> dma_buf_of_video_surface(VideoFramePixelsView const&);
#endif

// A view of the planes in the frame's buffer, absent when a surface holds them instead. Attached alpha is viewed as a
// plane too, and the view is absent if it cannot be, as when it is in a surface or differs in depth.
Optional<Gfx::YUVData> yuv_data_of(VideoFrameView const&);

// Converts the pixels to RGBA in memory, wherever they are, if this process can read them.
ErrorOr<NonnullRefPtr<Gfx::Bitmap>> bitmap_of(VideoFrameView const&);

// A reference to a frame that Rust made, which keeps what the frame's view borrows alive.
class RetainedVideoFrame {
public:
    // Takes over the one reference that Rust handed over with the frame.
    static Optional<RetainedVideoFrame> adopt(LadybirdMediaRustVideoFrame const*);

    RetainedVideoFrame(RetainedVideoFrame const&);
    RetainedVideoFrame(RetainedVideoFrame&&);
    RetainedVideoFrame& operator=(RetainedVideoFrame const&);
    RetainedVideoFrame& operator=(RetainedVideoFrame&&);
    ~RetainedVideoFrame();

    VideoFrameView const& view() const { return m_view; }

    // A separate reference for Rust to take over.
    LadybirdMediaRustVideoFrame const* retained_for_rust() const;
    LadybirdMediaRustVideoFrame const* borrowed_for_rust() const { return m_frame; }

    bool operator==(RetainedVideoFrame const& other) const { return m_frame == other.m_frame; }

private:
    explicit RetainedVideoFrame(LadybirdMediaRustVideoFrame const*);

    LadybirdMediaRustVideoFrame const* m_frame { nullptr };
    VideoFrameView m_view;
};

}
