/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>

namespace Web::Compositor {

// An image with the data it is decoded from. A compositor whose display lists draw it by its id has it decoded itself, so the
// pixels of a still image come and go, and an animated image advances, without this process. painting/drawn_image.rs owns
// it, on whichever threads hold a display list that draws it.
class EncodedImage {
    AK_MAKE_NONCOPYABLE(EncodedImage);
    AK_MAKE_NONMOVABLE(EncodedImage);

public:
    AK_ALLOC_WITH_KMALLOC;

    EncodedImage(Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes, Core::AnonymousBuffer encoded_data);
    EncodedImage(Gfx::DecodedImageFrame const& first_frame, Compositing::ImageAnimation, Core::AnonymousBuffer encoded_data);
    ~EncodedImage();

    u64 id() const { return m_resource.id.value(); }
    Gfx::IntSize natural_size() const { return m_resource.natural_size; }
    // The compositor holds the same memory.
    Core::AnonymousBuffer const& encoded_data() const { return m_resource.encoded_data; }

    // The pixels the image has in this process, if any, which a compositor starts out with.
    void set_pixels(Optional<Gfx::DecodedImageFrame>);
    // Has every compositor start the animation over from now, or stop it.
    void set_is_animating(bool);
    // Only the start time changes, which the registry of what the compositors have registered guards.
    Compositing::ImageAnimation const& animation() const { return *m_resource.animation; }
    // Only while the registry of what the compositors have registered is locked, which guards the pixels.
    Compositing::EncodedImageResource const& resource_while_registry_is_locked() const { return m_resource; }

private:
    Compositing::EncodedImageResource m_resource;
};

}
