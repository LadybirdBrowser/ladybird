/*
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Variant.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Color.h>
#include <LibGfx/Size.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Subsampling.h>

namespace Media {

class VideoFrameStorage;
class VideoSurface;

using VideoFramePixels = Variant<Core::AnonymousBuffer, NonnullRefPtr<VideoSurface>>;

class MEDIACODECS_API VideoFrame final : public AtomicRefCounted<VideoFrame> {

public:
    VideoFrame(
        AK::Duration timestamp,
        AK::Duration duration,
        Gfx::Size<u32> size,
        u8 bit_depth,
        Subsampling subsampling,
        ColorMetadata color_metadata,
        NonnullRefPtr<VideoFrameStorage>,
        Optional<Gfx::AlphaType> alpha_type);
    ~VideoFrame();

    // Tells this frame apart from every other frame in this process, including ones whose storage it shares.
    u64 id() const { return m_id; }

    AK::Duration timestamp() const { return m_timestamp; }
    AK::Duration duration() const { return m_duration; }
    AK::Duration end() const { return m_timestamp + m_duration; }
    bool contains_timestamp(AK::Duration timestamp) { return timestamp >= m_timestamp && timestamp < end(); }
    static AK::Duration conservative_end_of(AK::Duration timestamp, AK::Duration duration) { return timestamp + duration.scaled_by(3, 2); }
    AK::Duration conservative_end() const { return conservative_end_of(m_timestamp, m_duration); }

    Gfx::Size<u32> size() const { return m_size; }
    u32 width() const { return size().width(); }
    u32 height() const { return size().height(); }

    u8 bit_depth() const { return m_bit_depth; }
    Subsampling subsampling() const { return m_subsampling; }
    ColorMetadata const& color_metadata() const { return m_color_metadata; }
    CodingIndependentCodePoints const& cicp() const { return m_color_metadata.cicp; }
    // How the frame's alpha relates to its colour. A frame without one is opaque.
    Optional<Gfx::AlphaType> alpha_type() const { return m_alpha_type; }

    // Alpha that is the luma of another picture, held in storage apart from the storage of this frame's colour.
    struct AttachedAlpha {
        NonnullRefPtr<VideoFrameStorage> storage;
        u8 bit_depth { 0 };
    };
    Optional<AttachedAlpha> const& attached_alpha() const { return m_attached_alpha; }
    // The alpha type of a frame whose alpha is a plane of the storage that holds its colour.
    Optional<Gfx::AlphaType> alpha_type_in_storage() const;

    // Makes a frame of this frame's colour with the luma of the other frame's picture attached as its alpha. Fails for
    // a frame that has alpha already, or pictures of different sizes.
    ErrorOr<NonnullRefPtr<VideoFrame>> with_alpha_from(VideoFrame const& alpha_frame, Gfx::AlphaType) const;
    ErrorOr<NonnullRefPtr<VideoFrame>> with_attached_alpha(AttachedAlpha, Gfx::AlphaType) const;

    // A view of the planes in the frame's buffer, absent when a surface holds them instead. Attached alpha is viewed
    // as a plane too, and the view is absent if it cannot be, as when it is in a surface or differs in depth.
    Optional<Gfx::YUVData> yuv_data() const;

    // The surface holding the frame's pixels, null when they are in a buffer instead.
    RefPtr<VideoSurface> surface() const;

    // The buffer holding the frame's pixels, invalid when a surface holds them instead.
    Core::AnonymousBuffer pixel_buffer() const;

    // Converts the pixels to RGBA in memory, wherever they are, if this process can read them.
    ErrorOr<NonnullRefPtr<Gfx::Bitmap>> to_bitmap() const;

    NonnullRefPtr<VideoFrameStorage> const& storage() const { return m_storage; }

private:
    u64 m_id { 0 };
    AK::Duration m_timestamp;
    AK::Duration m_duration;
    Gfx::Size<u32> m_size;
    u8 m_bit_depth;
    Subsampling m_subsampling;
    ColorMetadata m_color_metadata;
    Optional<Gfx::AlphaType> m_alpha_type;
    NonnullRefPtr<VideoFrameStorage> m_storage;
    Optional<AttachedAlpha> m_attached_alpha;
};

}
