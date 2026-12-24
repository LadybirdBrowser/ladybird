/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Forward.h>
#include <AK/NonnullRefPtr.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibCompositing/Export.h>
#include <LibCompositing/Forward.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Forward.h>
#include <LibIPC/Forward.h>

namespace Compositing {

struct DisplayListFontResource {
    FontResourceId id;
    NonnullRefPtr<Gfx::Font const> font;
};

struct COMPOSITING_API DisplayListFontDescription {
    static DisplayListFontDescription of(Gfx::Font const&);

    FontResourceId id;
    u64 typeface_id { 0 };
    float point_size { 0 };
    Gfx::FontVariationSettings variation_settings;
    Gfx::FontSynthesis synthesis;
    Gfx::FontMetricsOverrides metrics_overrides;
    Gfx::FontPalette palette;
    bool is_invisible { false };
};

struct TypefaceRegistration {
    u64 typeface_id { 0 };
    NonnullRefPtr<Gfx::Typeface const> typeface;
};

struct DisplayListImageFrameResource {
    ImageFrameResourceId id;
    Gfx::DecodedImageFrame frame;
};

// A still image, which the compositor has decoded while its display lists draw it.
struct EncodedImageResource {
    ImageFrameResourceId id;
    // The size of the image in its own pixels, of which the pixels it has at the time may be a reduction.
    Gfx::IntSize natural_size;
    bool can_decode_at_reduced_sizes { false };
    // The bytes of the image file, which only the image decoder reads.
    Core::AnonymousBuffer encoded_data;
    // The image decoded already, if it is.
    Optional<Gfx::DecodedImageFrame> pixels;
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
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::DisplayListFontDescription const&);
template<>
COMPOSITING_API ErrorOr<Compositing::DisplayListFontDescription> decode(Decoder&);

template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::TypefaceRegistration const&);
template<>
COMPOSITING_API ErrorOr<Compositing::TypefaceRegistration> decode(Decoder&);

template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::DisplayListImageFrameResource const&);
template<>
COMPOSITING_API ErrorOr<Compositing::DisplayListImageFrameResource> decode(Decoder&);

template<>
COMPOSITING_API ErrorOr<void> encode(Encoder&, Compositing::EncodedImageResource const&);
template<>
COMPOSITING_API ErrorOr<Compositing::EncodedImageResource> decode(Decoder&);

}
