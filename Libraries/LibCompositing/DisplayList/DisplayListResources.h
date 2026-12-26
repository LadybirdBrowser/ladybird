/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Forward.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibCompositing/Export.h>
#include <LibCompositing/Forward.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Forward.h>
#include <LibIPC/Forward.h>

namespace Compositing {

struct DisplayListImageFrameResource {
    ImageFrameResourceId id;
    Gfx::DecodedImageFrame frame;
};

// How an animated image moves through its frames.
struct ImageAnimation {
    Vector<u32> frame_durations_in_milliseconds;
    // How often it moves through all of them, or 0 for one that goes on forever.
    u32 loop_count { 0 };
    // Without it, the image stays on the frame it shows.
    Optional<MonotonicTime> start_time;
};

// An image that the compositor has decoded while its display lists draw it.
struct EncodedImageResource {
    ImageFrameResourceId id;
    // The size of the image in its own pixels, of which the pixels it has at the time may be a reduction.
    Gfx::IntSize natural_size;
    bool can_decode_at_reduced_sizes { false };
    // The bytes of the image file, which only the image decoder reads.
    Core::AnonymousBuffer encoded_data;
    // The image decoded already, if it is, or the first frame of an animated image, which always has it.
    Optional<Gfx::DecodedImageFrame> pixels;
    // Only for an animated image.
    Optional<ImageAnimation> animation;
};

// The -webkit-font-smoothing values the recorder writes as a byte, in the order the CSS enum declares them.
enum class FontSmoothing : u8 {
    Auto,
    None,
    Antialiased,
    SubpixelAntialiased,
};

}

namespace IPC {

template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::DisplayListImageFrameResource const&);
template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::ImageAnimation const&);
template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::EncodedImageResource const&);

}
