/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/Export.h>
#include <LibGfx/DecodedImageFrame.h>

namespace Compositing {

struct ImageForceDarkVerdict {
    // Whether force dark inverts the lightness of an image with these pixels, as it does an icon or line art.
    bool as_image { false };
    // Whether it does when the image is drawn as a background fill: Only a light one.
    bool as_fill { false };
};
COMPOSITING_API ImageForceDarkVerdict classify_image_frame_for_force_dark(Gfx::DecodedImageFrame const&);

// An image frame that a client registered. Whatever draws it holds it, so it outlasts its registration for as long as
// it is drawn.
class COMPOSITING_API RegisteredImageFrame final : public RefCounted<RegisteredImageFrame> {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit RegisteredImageFrame(Gfx::DecodedImageFrame);
    explicit RegisteredImageFrame(EncodedImageResource);

    // None for a still image that has no pixels at the time.
    Optional<Gfx::DecodedImageFrame> const& frame() const { return m_frame; }
    // The size of the image in its own pixels, which display lists name parts of it in. The frame may hold a reduction.
    Gfx::IntSize natural_size() const { return m_natural_size; }
    // The bytes of the file of a still image.
    Core::AnonymousBuffer const& encoded_data() const { return m_encoded_data; }
    // Whether force-dark should invert this image, drawn as an image or as a background fill.
    bool should_force_dark(bool as_fill = false) const;

    // Shows other pixels, or none, under the id the display lists keep drawing, as an animated image moves to its next
    // frame, or a still image is decoded.
    void replace_pixels(Optional<Gfx::DecodedImageFrame>);
    // Shows the frame, unless it does already.
    void show(Gfx::DecodedImageFrame const&);
    // A stamp for the pixels that replaced the ones the frame had before, or none for a frame that still has the
    // pixels it was registered with. No two replacements share a stamp, so an equal stamp always means the same
    // pixels.
    Optional<u64> generation_of_replaced_pixels() const { return m_generation_of_replaced_pixels; }

private:
    Optional<Gfx::DecodedImageFrame> m_frame;
    Gfx::IntSize m_natural_size;
    Core::AnonymousBuffer m_encoded_data;
    mutable Optional<ImageForceDarkVerdict> m_force_dark_verdict;
    Optional<u64> m_generation_of_replaced_pixels;
};

class COMPOSITING_API RegisteredImageFrames {
public:
    void register_image_frame(DisplayListImageFrameResource);
    void register_encoded_image(EncodedImageResource);
    void unregister_image_frame(ImageFrameResourceId);

    RefPtr<RegisteredImageFrame> image_frame(ImageFrameResourceId) const;

private:
    HashMap<u64, NonnullRefPtr<RegisteredImageFrame>> m_image_frames_by_id;
};

}
