/*
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/FontCascadeList.h>
#include <LibGfx/RustFFI.h>
#include <LibUnicode/CharacterTypes.h>

namespace Gfx {

namespace {

Atomic<PendingFaceResolver> s_pending_face_resolver;

}

void set_pending_face_resolver(PendingFaceResolver resolver)
{
    s_pending_face_resolver.store(resolver, AK::MemoryOrder::memory_order_relaxed);
}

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

void FontCascadeListBuilder::add(NonnullRefPtr<Font const> font, Vector<UnicodeRange> unicode_ranges)
{
    m_fonts.append({ move(font), move(unicode_ranges) });
}

void FontCascadeListBuilder::add_pending_face(Vector<UnicodeRange> unicode_ranges, u64 face_id, PendingFontState state, PendingFaceFont font)
{
    if (!unicode_ranges.is_empty())
        m_pending_faces.append({ m_fonts.size(), move(unicode_ranges), face_id, state, move(font) });
}

void FontCascadeListBuilder::extend(FontCascadeListBuilder&& other, FamilyKind kind)
{
    if (kind == FamilyKind::Generic) {
        for (auto& entry : other.m_fonts)
            entry.is_generic = true;
    }
    for (auto& pending : other.m_pending_faces) {
        pending.font_index += m_fonts.size();
        m_pending_faces.append(move(pending));
    }
    m_fonts.extend(move(other.m_fonts));
}

void FontCascadeListBuilder::extend_fallback(FontCascadeListBuilder const& other)
{
    m_fallback_fonts.extend(other.m_fonts);
}

// https://drafts.csswg.org/css-fonts/#first-available-font
Gfx::Font const& FontCascadeList::first_available_font() const
{
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_first_available_font(this));
}

Gfx::Font const& FontCascadeList::font_for_code_point(u32 code_point, EmojiPresentationResult presentation, Lookup lookup) const
{
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_font_for_code_point(this,
        code_point, presentation.presentation == EmojiPresentation::Emoji, presentation.forced == ForcedPresentation::Yes, lookup == Lookup::Live));
}

NonnullRefPtr<FontCascadeList const> FontCascadeListBuilder::build()
{
    // NB: The fonts that pending faces have by now stay alive until the cascade holds them.
    Vector<RefPtr<Font const>> pending_fonts;
    // The entries as flat arrays, in the order that a lookup visits them.
    auto flatten = [&](Vector<Entry> const& fonts, Vector<PendingEntry>& pending_faces, Vector<FFI::FfiCascadeSnapshotRange>& ranges) {
        Vector<FFI::FfiCascadeSnapshotEntry> entries;
        auto append = [&](Font const* font, ReadonlySpan<UnicodeRange> unicode_ranges, bool is_generic, u64 face_id = 0, PendingFontState state = PendingFontState::Visible, PendingFaceFont* pending_font = nullptr) {
            entries.append({ .font = font, .range_offset = ranges.size(), .range_count = unicode_ranges.size(), .face_id = face_id, .pending_state = to_underlying(state), .is_generic = is_generic, .pending_font = pending_font });
            for (auto const& range : unicode_ranges)
                ranges.append({ range.min_code_point(), range.max_code_point() });
        };
        size_t pending_index = 0;
        auto take_pending_faces_up_to = [&](size_t font_index) {
            for (; pending_index < pending_faces.size() && pending_faces[pending_index].font_index <= font_index; ++pending_index) {
                auto& face = pending_faces[pending_index];
                // A face whose display period has failed never contributes a glyph and never blocks the faces after it.
                // Only a live lookup still asks the document for it.
                pending_fonts.append(face.state == PendingFontState::Failed || !face.font ? nullptr : face.font());
                append(pending_fonts.last().ptr(), face.unicode_ranges, false, face.face_id, face.state, face.font ? new PendingFaceFont(move(face.font)) : nullptr);
            }
        };
        for (size_t font_index = 0; font_index < fonts.size(); ++font_index) {
            take_pending_faces_up_to(font_index);
            append(fonts[font_index].font.ptr(), fonts[font_index].unicode_ranges, fonts[font_index].is_generic);
        }
        take_pending_faces_up_to(fonts.size());
        return entries;
    };
    Vector<FFI::FfiCascadeSnapshotRange> ranges;
    Vector<FFI::FfiCascadeSnapshotRange> fallback_ranges;
    Vector<PendingEntry> no_pending_faces;
    auto entries = flatten(m_fonts, m_pending_faces, ranges);
    auto fallback_entries = flatten(m_fallback_fonts, no_pending_faces, fallback_ranges);
    // The system fallback matches against the request of the cascade.
    auto request = m_system_fallback_request.value_or(SystemFallbackRequest {});
    Vector<FFI::FfiVariationAxis, 3> variations;
    for (auto const& axis : request.variations.to_sorted_list())
        variations.append({ axis.tag.to_u32(), axis.value });
    FFI::FfiCascadeSnapshot snapshot {
        .entries = entries.data(),
        .entry_count = entries.size(),
        .ranges = ranges.data(),
        .range_count = ranges.size(),
        .fallback_entries = fallback_entries.data(),
        .fallback_entry_count = fallback_entries.size(),
        .fallback_ranges = fallback_ranges.data(),
        .fallback_range_count = fallback_ranges.size(),
        .last_resort_font = m_last_resort_font.ptr(),
        .system_fallback_features = reinterpret_cast<FFI::FfiShapeFeature const*>(request.shape_features.data()),
        .system_fallback_feature_count = request.shape_features.size(),
        .system_fallback_point_size = request.point_size,
        .system_fallback_weight = request.weight,
        .system_fallback_width = request.width,
        .system_fallback_slope = request.slope,
        .system_fallback_variations = variations.data(),
        .system_fallback_variation_count = variations.size(),
        .system_fallback_synthesis = {
            .oblique_angle = request.oblique_angle,
            .allows_weight = request.allows_weight_synthesis,
            .allows_style = request.allows_style_synthesis,
            .allows_small_caps = request.allows_small_caps_synthesis,
        },
        .has_system_fallback = m_system_fallback_request.has_value(),
    };
    return adopt_ref(*static_cast<FontCascadeList const*>(FFI::ladybird_gfx_frozen_font_list_build(&snapshot)));
}

bool FontCascadeList::equals(FontCascadeList const& other) const
{
    return FFI::ladybird_gfx_frozen_font_lists_equal(this, &other);
}

bool FontCascadeList::fills_toward(FontCascadeList const& resolved) const
{
    return FFI::ladybird_gfx_font_cascade_list_fills_toward(this, &resolved);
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
void const* ladybird_gfx_pending_face_font(void*);
void ladybird_gfx_pending_face_font_release(void*);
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

// NB: Rust reads the features of the system fallback request as its FfiShapeFeature.
static_assert(sizeof(Gfx::ShapeFeature) == sizeof(Gfx::FFI::FfiShapeFeature));
static_assert(offsetof(Gfx::ShapeFeature, value) == offsetof(Gfx::FFI::FfiShapeFeature, value));
static_assert(offsetof(Gfx::ShapeFeature, set_by_feature_settings) == offsetof(Gfx::FFI::FfiShapeFeature, set_by_feature_settings));
static_assert(offsetof(Gfx::ShapeFeature, requested_by_font_variant_caps) == offsetof(Gfx::FFI::FfiShapeFeature, requested_by_font_variant_caps));

// Asks the document for the load of the face, and gives the state of the face, or 3 for a face that is gone.
extern "C" u8 ladybird_gfx_pending_face_resolve(u64 id)
{
    auto resolve = Gfx::s_pending_face_resolver.load(AK::MemoryOrder::memory_order_relaxed);
    auto state = resolve ? resolve(id) : Optional<Gfx::PendingFontState> {};
    return state.has_value() ? to_underlying(*state) : 3;
}

extern "C" void const* ladybird_gfx_pending_face_font(void* font)
{
    return (*static_cast<Gfx::PendingFaceFont*>(font))().leak_ref();
}

extern "C" void ladybird_gfx_pending_face_font_release(void* font)
{
    delete static_cast<Gfx::PendingFaceFont*>(font);
}
