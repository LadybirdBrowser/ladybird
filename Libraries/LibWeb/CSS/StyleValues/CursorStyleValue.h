/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <LibGC/Weak.h>
#include <LibGfx/Color.h>
#include <LibGfx/Cursor.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>

namespace Web::Layout::RustFFI {

struct FfiStyleCursorImage;

}

namespace Web::CSS {

// A cursor value with an image, and the bitmap its image was last painted into.
class CursorStyleValue final : public RefCounted<CursorStyleValue> {
public:
    explicit CursorStyleValue(RustStyleValueHandle);

    RustStyleValueHandle const& value() const { return m_value; }

    Optional<Gfx::ImageCursor> make_image_cursor(Layout::NodeWithStyle const&, Layout::RustFFI::FfiStyleCursorImage const&) const;

private:
    RustStyleValueHandle m_value;
    // The image that the bitmap shows: image-set() can select another at another scale.
    mutable GC::Weak<HTML::DecodedImageData> m_cached_image_data;
    mutable void const* m_cached_gradient { nullptr };
    mutable Optional<Color> m_cached_bitmap_color;
    mutable Optional<PreferredColorScheme> m_cached_bitmap_color_scheme;
    mutable Optional<Gfx::ShareableBitmap> m_cached_bitmap;
};

}
