/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>

namespace Web::Compositor {

// A still image that display lists draw by its id with the pixels it has at the time, if any. A compositor that draws it
// is told of its pixels apart from the display lists, so that they can come and go without another recording. Display
// lists hold it on every thread that has one.
class StillImage final : public AtomicRefCounted<StillImage> {
    AK_MAKE_NONCOPYABLE(StillImage);
    AK_MAKE_NONMOVABLE(StillImage);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit StillImage(Gfx::IntSize natural_size);
    ~StillImage();

    u64 id() const { return m_id; }
    Gfx::IntSize natural_size() const { return m_natural_size; }

    void set_pixels(Optional<Gfx::DecodedImageFrame>);
    // Only while the registry of what the compositors have registered is locked, which guards the pixels.
    Optional<Gfx::DecodedImageFrame> const& pixels_while_registry_is_locked() const { return m_pixels; }

private:
    u64 const m_id;
    Gfx::IntSize const m_natural_size;
    Optional<Gfx::DecodedImageFrame> m_pixels;
};

// What painting/drawn_image.rs reads of a still image.
struct FfiStillImageFacts {
    u64 id;
    i32 natural_width;
    i32 natural_height;
};

}
