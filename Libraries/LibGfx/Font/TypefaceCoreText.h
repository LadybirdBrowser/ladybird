/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <LibGfx/Font/Typeface.h>

#include <CoreText/CoreText.h>

namespace Gfx {

// CoreText gives some typefaces without their font data: the system UI fonts, and the installed fonts whose data CoreText
// cannot load back. HarfBuzz reads their tables through CoreText.

// The system UI font of a design, which answers with the style that it was asked for. A style always gives the same
// typeface.
RefPtr<Typeface> system_ui_typeface(SystemUIFontStyle);

// The installed font that has this PostScript name.
ErrorOr<NonnullRefPtr<Typeface>> try_load_core_text_typeface(String const& postscript_name, Optional<SystemFontIdentifier> = {});

// The CoreText font of a typeface without font data, which the typeface keeps. Null for any other typeface.
CTFontRef core_text_font_of(Typeface const&);

// The CoreText font of a face in font data. The upper 16 bits of the index select a named instance, from 1, whose
// coordinates the font gets as a variation. CoreText keeps the backing while it uses the data. Null if CoreText does
// not load the face.
CTFontRef create_core_text_font_from_data(NonnullRefPtr<Typeface::FontDataBacking>, ReadonlyBytes, u32 ttc_index);

// Whether CoreText loads a face of font data the way the compositor does to draw it.
bool core_text_accepts_font_data(NonnullRefPtr<Typeface::FontDataBacking>, u32 ttc_index);

// Checks the faces of font data the way core_text_accepts_font_data() does. It keeps what CoreText made of the last data
// that it was given, for the next face of the same data.
class CoreTextFaceChecker {
    AK_MAKE_NONCOPYABLE(CoreTextFaceChecker);
    AK_MAKE_NONMOVABLE(CoreTextFaceChecker);

public:
    CoreTextFaceChecker() = default;
    ~CoreTextFaceChecker();

    bool accepts(NonnullRefPtr<Typeface::FontDataBacking>, u32 ttc_index);

private:
    RefPtr<Typeface::FontDataBacking> m_backing;
    CFArrayRef m_descriptors { nullptr };
};

// Whether a typeface has glyphs that are bitmaps, as Apple Color Emoji does.
bool typeface_has_bitmap_glyphs(Typeface const&);

// A copy of a CoreText font at a size, with these coordinates on top of the variation of the font. Without
// coordinates, the copy keeps the variation of the font. Null if CoreText does not make the copy.
CTFontRef create_core_text_font_with_variations(CTFontRef, CGFloat size, ReadonlySpan<FontVariationAxis>);

// The first named instance of a face, counted from 0, whose coordinates are the variation of a CoreText font.
// CoreText leaves the axes at their default values out of the variation.
Optional<unsigned> named_instance_with_variation(hb_face_t*, CFDictionaryRef variation);

}
