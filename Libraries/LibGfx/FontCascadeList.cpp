/*
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibGfx/FontCascadeList.h>
#include <LibGfx/RustFFI.h>
#include <LibUnicode/CharacterTypes.h>

namespace Gfx {

size_t request_wanted_pending_faces()
{
    return FFI::ladybird_gfx_request_wanted_pending_faces();
}

EmojiPresentationResult emoji_presentation_for_code_point(u32 code_point, Optional<u32> next_code_point, Optional<u32> code_point_after_next)
{
    // VARIATION SELECTOR-16 (emoji)
    if (next_code_point == 0xFE0Fu)
        return { EmojiPresentation::Emoji, ForcedPresentation::Yes };
    // VARIATION SELECTOR-15 (text)
    if (next_code_point == 0xFE0Eu)
        return { EmojiPresentation::Text, ForcedPresentation::Yes };

    // https://www.unicode.org/reports/tr51/#Diversity
    // "Emoji presentation selectors are neither needed nor recommended for emoji characters when they are followed by
    //  emoji modifiers, and should not be used in newly generated emoji modifier sequences; the emoji modifier
    //  automatically implies the emoji presentation style."
    if (next_code_point.has_value() && *next_code_point >= 0x1F3FBu && *next_code_point <= 0x1F3FFu && Unicode::code_point_has_emoji_modifier_base_property(code_point))
        return { EmojiPresentation::Emoji, ForcedPresentation::Yes };

    // https://www.unicode.org/reports/tr51/#def_emoji_zwj_sequence
    // NB: A ZERO WIDTH JOINER between two pictographic characters joins them into an emoji ZWJ sequence, which is one
    //     emoji, so it takes emoji presentation even when the first character's own default is text, as in U+1F441
    //     U+200D U+1F5E8. A joiner that no pictographic character follows joins nothing.
    if (next_code_point == 0x200Du && code_point_after_next.has_value()
        && Unicode::code_point_has_extended_pictographic_property(code_point)
        && Unicode::code_point_has_extended_pictographic_property(*code_point_after_next))
        return { EmojiPresentation::Emoji, ForcedPresentation::Yes };

    if (Unicode::code_point_has_emoji_presentation_property(code_point))
        return { EmojiPresentation::Emoji, ForcedPresentation::No };
    return { EmojiPresentation::Text, ForcedPresentation::No };
}

// https://drafts.csswg.org/css-fonts/#first-available-font
Gfx::Font const& FontCascadeList::first_available_font() const
{
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_first_available_font(this));
}

Font const* FontCascadeList::font_at(size_t index) const
{
    return static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_font(this, index));
}

void FontCascadeList::ref() const
{
    FFI::ladybird_gfx_frozen_font_list_retain(this);
}

void FontCascadeList::unref() const
{
    FFI::ladybird_gfx_frozen_font_list_release(this);
}

}

extern "C" {
u8 ladybird_gfx_emoji_presentation_for_code_point(u32, u32, bool, u32, bool);
u8 ladybird_gfx_pending_face_resolve(u64);
}

// Called by Libraries/LibWeb/Bindings/Rust/src/css/font_face.rs.
extern "C" void ladybird_gfx_set_pending_face_resolver(u8 (*)(u64));

// Resolves a pending face by the number the document knows it by. LibWeb installs it, and live lookups and the loads that
// render passes want resolve faces through it.
static Atomic<u8 (*)(u64)> s_pending_face_resolver;

extern "C" void ladybird_gfx_set_pending_face_resolver(u8 (*resolver)(u64))
{
    s_pending_face_resolver.store(resolver, AK::MemoryOrder::memory_order_relaxed);
}

extern "C" u8 ladybird_gfx_emoji_presentation_for_code_point(u32 code_point, u32 next_code_point, bool has_next_code_point, u32 code_point_after_next, bool has_code_point_after_next)
{
    auto result = Gfx::emoji_presentation_for_code_point(
        code_point,
        has_next_code_point ? Optional<u32> { next_code_point } : Optional<u32> {},
        has_code_point_after_next ? Optional<u32> { code_point_after_next } : Optional<u32> {});
    u8 encoded = 0;
    if (result.presentation == Gfx::EmojiPresentation::Emoji)
        encoded |= 1;
    if (result.forced == Gfx::ForcedPresentation::Yes)
        encoded |= 2;
    return encoded;
}

// Asks the document for the load of the face, and gives the state of the face, or 3 for a face that is gone.
extern "C" u8 ladybird_gfx_pending_face_resolve(u64 id)
{
    auto resolve = s_pending_face_resolver.load(AK::MemoryOrder::memory_order_relaxed);
    return resolve ? resolve(id) : 3;
}
