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

FontCascadeList::~FontCascadeList()
{
    if (m_frozen_list)
        FFI::ladybird_gfx_frozen_font_list_release(m_frozen_list);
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

void FontCascadeList::add(NonnullRefPtr<Font const> font, Vector<UnicodeRange> unicode_ranges)
{
    m_fonts.append({ move(font), move(unicode_ranges) });
}

void FontCascadeList::add_pending_face(Vector<UnicodeRange> unicode_ranges, u64 face_id, PendingFontState state, PendingFaceFont font)
{
    if (!unicode_ranges.is_empty())
        m_pending_faces.append({ m_fonts.size(), move(unicode_ranges), face_id, state, move(font) });
}

void FontCascadeList::extend(FontCascadeList&& other)
{
    for (auto& pending : other.m_pending_faces) {
        pending.font_index += m_fonts.size();
        m_pending_faces.append(move(pending));
    }
    m_fonts.extend(move(other.m_fonts));
}

void FontCascadeList::extend_fallback(FontCascadeList const& other)
{
    m_fallback_fonts.extend(other.m_fonts);
}

// https://drafts.csswg.org/css-fonts/#first-available-font
Gfx::Font const& FontCascadeList::first_available_font() const
{
    VERIFY(m_frozen_list);
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_first_available_font(m_frozen_list));
}

Gfx::Font const& FontCascadeList::font_for_code_point(u32 code_point, EmojiPresentationResult presentation, Lookup lookup) const
{
    VERIFY(m_frozen_list);
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_font_for_code_point(m_frozen_list,
        code_point, presentation.presentation == EmojiPresentation::Emoji, presentation.forced == ForcedPresentation::Yes, lookup == Lookup::Live));
}

void FontCascadeList::freeze()
{
    VERIFY(!m_frozen_list);
    // NB: The fonts that pending faces have by now stay alive until the frozen list holds them.
    Vector<RefPtr<Font const>> pending_fonts;
    // The entries as flat arrays, in the order that a lookup visits them.
    auto flatten = [&](Vector<Entry> const& fonts, Vector<PendingEntry>& pending_faces, Vector<FFI::FfiCascadeSnapshotRange>& ranges) {
        Vector<FFI::FfiCascadeSnapshotEntry> entries;
        auto append = [&](Font const* font, ReadonlySpan<UnicodeRange> unicode_ranges, u64 face_id = 0, PendingFontState state = PendingFontState::Visible, PendingFaceFont* pending_font = nullptr) {
            entries.append({ .font = font, .range_offset = ranges.size(), .range_count = unicode_ranges.size(), .face_id = face_id, .pending_state = to_underlying(state), .pending_font = pending_font });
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
                append(pending_fonts.last().ptr(), face.unicode_ranges, face.face_id, face.state, face.font ? new PendingFaceFont(move(face.font)) : nullptr);
            }
        };
        for (size_t font_index = 0; font_index < fonts.size(); ++font_index) {
            take_pending_faces_up_to(font_index);
            append(fonts[font_index].font.ptr(), fonts[font_index].unicode_ranges);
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
        .has_system_fallback = m_system_fallback_request.has_value(),
    };
    m_frozen_list = FFI::ladybird_gfx_frozen_font_list_build(&snapshot);
}

bool FontCascadeList::equals(FontCascadeList const& other) const
{
    VERIFY(m_frozen_list && other.m_frozen_list);
    return FFI::ladybird_gfx_frozen_font_lists_equal(m_frozen_list, other.m_frozen_list);
}

bool FontCascadeList::fills_toward(FontCascadeList const& resolved) const
{
    VERIFY(m_frozen_list && resolved.m_frozen_list);
    return FFI::ladybird_gfx_font_cascade_list_fills_toward(this, &resolved);
}

}

extern "C" {
void const* ladybird_gfx_font_cascade_list_first(void const*);
void ladybird_gfx_font_cascade_list_ref(void const*);
void ladybird_gfx_font_cascade_list_unref(void const*);
u8 ladybird_gfx_emoji_presentation_for_code_point(u32, u32, bool, u32, bool);
void const* ladybird_gfx_font_cascade_list_frozen(void const*);
u8 ladybird_gfx_pending_face_resolve(u64);
void const* ladybird_gfx_pending_face_font(void*);
void ladybird_gfx_pending_face_font_release(void*);
}

extern "C" void const* ladybird_gfx_font_cascade_list_first(void const* list)
{
    VERIFY(list);
    return &static_cast<Gfx::FontCascadeList const*>(list)->first();
}

extern "C" void ladybird_gfx_font_cascade_list_ref(void const* list)
{
    VERIFY(list);
    static_cast<Gfx::FontCascadeList const*>(list)->ref();
}

extern "C" void ladybird_gfx_font_cascade_list_unref(void const* list)
{
    VERIFY(list);
    static_cast<Gfx::FontCascadeList const*>(list)->unref();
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

extern "C" void const* ladybird_gfx_font_cascade_list_frozen(void const* list)
{
    VERIFY(list);
    return static_cast<Gfx::FontCascadeList const*>(list)->frozen_list();
}

// NB: Rust reads the features of the system fallback request as its FfiShapeFeature.
static_assert(sizeof(Gfx::ShapeFeature) == sizeof(Gfx::FFI::FfiShapeFeature));
static_assert(offsetof(Gfx::ShapeFeature, value) == offsetof(Gfx::FFI::FfiShapeFeature, value));
static_assert(offsetof(Gfx::ShapeFeature, set_by_feature_settings) == offsetof(Gfx::FFI::FfiShapeFeature, set_by_feature_settings));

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
