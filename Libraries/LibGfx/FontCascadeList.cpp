/*
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/Singleton.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/FontCascadeList.h>
#include <LibGfx/RustFFI.h>
#include <LibUnicode/CharacterTypes.h>

namespace Gfx {

namespace {

// The pending faces a frozen cascade can name, by number. A render pass never touches a face: the frozen cascade it
// reads carries only the number, and the document turns numbers back into faces after the pass has ended. Faces are
// still created and destroyed wherever a cascade is built or let go of, which need not be the document thread.
struct PendingFaceRegistry {
    AK_ALLOC_WITH_KMALLOC;

    Mutex mutex;
    HashMap<u64, FontCascadeList::PendingFace*> faces;
};

Singleton<PendingFaceRegistry> s_pending_face_registry;

Atomic<u64> s_next_pending_face_id { 1 };

}

FontCascadeList::PendingFace::PendingFace(UnicodeRange enclosing, Vector<UnicodeRange> ranges, Function<PendingFontState()> resolve, Function<RefPtr<Font const>()> resolved_font, Function<PendingFontState()> peek_state, u64 source_face_id)
    : m_enclosing_range(enclosing)
    , m_unicode_ranges(move(ranges))
    , m_resolve(move(resolve))
    , m_resolved_font(move(resolved_font))
    , m_peek_state(move(peek_state))
    , m_id(s_next_pending_face_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_source_face_id(source_face_id)
{
    MutexLocker locker(s_pending_face_registry->mutex);
    s_pending_face_registry->faces.set(m_id, this);
}

FontCascadeList::PendingFace::~PendingFace()
{
    MutexLocker locker(s_pending_face_registry->mutex);
    s_pending_face_registry->faces.remove(m_id);
}

RefPtr<FontCascadeList::PendingFace> FontCascadeList::PendingFace::with_id(u64 id)
{
    MutexLocker locker(s_pending_face_registry->mutex);
    auto face = s_pending_face_registry->faces.get(id);
    if (!face.has_value())
        return nullptr;
    // NB: A face whose last reference is being dropped on another thread stays registered until its destructor takes
    //     the mutex, so it must not be revived.
    if (!(*face)->try_ref())
        return nullptr;
    return adopt_ref(**face);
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

void FontCascadeList::add(NonnullRefPtr<Font const> font)
{
    m_first_available_font_cache = nullptr;
    m_fonts.append({ move(font), {} });
}

void FontCascadeList::add(NonnullRefPtr<Font const> font, Vector<UnicodeRange> unicode_ranges)
{
    m_first_available_font_cache = nullptr;
    if (unicode_ranges.is_empty()) {
        m_fonts.append({ move(font), {} });
        return;
    }
    u32 lowest_code_point = 0xFFFFFFFF;
    u32 highest_code_point = 0;

    for (auto& range : unicode_ranges) {
        lowest_code_point = min(lowest_code_point, range.min_code_point());
        highest_code_point = max(highest_code_point, range.max_code_point());
    }

    m_fonts.append({ move(font),
        Entry::RangeData {
            { lowest_code_point, highest_code_point },
            move(unicode_ranges),
        } });
}

void FontCascadeList::add_pending_face(Vector<UnicodeRange> unicode_ranges, Function<PendingFontState()> resolve, Function<RefPtr<Font const>()> resolved_font, Function<PendingFontState()> peek_state, u64 source_face_id)
{
    if (unicode_ranges.is_empty())
        return;

    u32 lowest_code_point = 0xFFFFFFFF;
    u32 highest_code_point = 0;
    for (auto const& range : unicode_ranges) {
        lowest_code_point = min(lowest_code_point, range.min_code_point());
        highest_code_point = max(highest_code_point, range.max_code_point());
    }

    m_pending_faces.append({ m_fonts.size(), adopt_ref(*new PendingFace(UnicodeRange { lowest_code_point, highest_code_point }, move(unicode_ranges), move(resolve), move(resolved_font), move(peek_state), source_face_id)) });
}

void FontCascadeList::extend(FontCascadeList const& other)
{
    m_first_available_font_cache = nullptr;
    for (auto const& pending : other.m_pending_faces)
        m_pending_faces.append({ m_fonts.size() + pending.font_index, pending.face });
    m_fonts.extend(other.m_fonts);
}

void FontCascadeList::extend_fallback(FontCascadeList const& other)
{
    m_fallback_fonts.extend(other.m_fonts);
}

// https://drafts.csswg.org/css-fonts/#first-available-font
Gfx::Font const& FontCascadeList::first_available_font() const
{
    if (m_first_available_font_cache && m_pending_faces.is_empty())
        return *m_first_available_font_cache;

    // The first available font, used for example in the definition of font-relative lengths such as ex or in the
    // definition of the line-height property, is defined to be the first font for which the character U+0020 (space)
    // is not excluded by a unicode-range, given the font families in the font-family list (or a user agent’s default
    // font if none are available).
    static constexpr u32 space_code_point = 0x20;

    size_t pending_index = 0;
    auto resolve_pending_faces = [&](size_t font_index) -> Font const* {
        while (pending_index < m_pending_faces.size()
            && m_pending_faces[pending_index].font_index <= font_index) {
            auto const& pending = m_pending_faces[pending_index++].face;
            if (!pending->covers(space_code_point))
                continue;
            // NB: Metric probes can use resident faces, but must not initiate font loads.
            if (auto* font = pending->resolved_font())
                return font;
        }
        return nullptr;
    };

    for (size_t font_index = 0; font_index < m_fonts.size(); ++font_index) {
        if (auto* font = resolve_pending_faces(font_index)) {
            m_first_available_font_cache = font;
            return *font;
        }
        auto const& entry = m_fonts[font_index];
        if (!entry.range_data.has_value()) {
            m_first_available_font_cache = entry.font.ptr();
            return *m_first_available_font_cache;
        }
        if (!entry.range_data->enclosing_range.contains(space_code_point))
            continue;

        for (auto const& range : entry.range_data->unicode_ranges) {
            if (range.contains(space_code_point)) {
                m_first_available_font_cache = entry.font.ptr();
                return *m_first_available_font_cache;
            }
        }
    }

    if (auto* font = resolve_pending_faces(m_fonts.size())) {
        m_first_available_font_cache = font;
        return *font;
    }

    m_first_available_font_cache = m_last_resort_font.ptr();
    return *m_first_available_font_cache;
}

Gfx::Font const& FontCascadeList::font_for_code_point(u32 code_point, EmojiPresentationResult presentation, Lookup lookup) const
{
    // NB: Only a unit test looks a code point up in a cascade that nobody froze.
    if (!m_frozen_list)
        freeze();
    return *static_cast<Font const*>(FFI::ladybird_gfx_frozen_font_list_font_for_code_point(m_frozen_list,
        code_point, presentation.presentation == EmojiPresentation::Emoji, presentation.forced == ForcedPresentation::Yes, lookup == Lookup::Live));
}

Vector<FontCascadeList::SnapshotEntry> FontCascadeList::snapshot_entries(Vector<Entry> const& fonts, bool include_pending_faces) const
{
    Vector<SnapshotEntry> entries;
    entries.ensure_capacity(fonts.size() + (include_pending_faces ? m_pending_faces.size() : 0));

    size_t pending_index = 0;
    auto take_pending_faces_up_to = [&](size_t font_index) {
        if (!include_pending_faces)
            return;
        while (pending_index < m_pending_faces.size() && m_pending_faces[pending_index].font_index <= font_index) {
            auto const& face = m_pending_faces[pending_index++].face;
            auto state = face->peek_state();
            // A face whose display period has failed never contributes a glyph and never blocks the faces after it.
            // Only a live lookup still asks the document for it.
            entries.append({
                .font = state == PendingFontState::Failed ? nullptr : face->resolved_font(),
                .unicode_ranges = face->unicode_ranges(),
                .pending_face_id = face->id(),
                .pending_state = state,
                .source_face_id = face->source_face_id(),
            });
        }
    };

    for (size_t font_index = 0; font_index < fonts.size(); ++font_index) {
        take_pending_faces_up_to(font_index);
        auto const& entry = fonts[font_index];
        entries.append({
            .font = entry.font.ptr(),
            .unicode_ranges = entry.range_data.has_value() ? entry.range_data->unicode_ranges.span() : ReadonlySpan<UnicodeRange> {},
        });
    }
    take_pending_faces_up_to(fonts.size());

    return entries;
}

Vector<FontCascadeList::SnapshotEntry> FontCascadeList::snapshot_entries() const
{
    return snapshot_entries(m_fonts, true);
}

Vector<FontCascadeList::SnapshotEntry> FontCascadeList::snapshot_fallback_entries() const
{
    return snapshot_entries(m_fallback_fonts, false);
}

// Gives the cascade to the callback as flat arrays, which are live for the call.
template<typename Callback>
static void with_flat_snapshot(FontCascadeList const& list, Callback callback)
{
    Vector<FFI::FfiCascadeSnapshotRange> ranges;
    Vector<FFI::FfiCascadeSnapshotRange> fallback_ranges;
    auto flatten = [](Vector<FontCascadeList::SnapshotEntry> const& entries, Vector<FFI::FfiCascadeSnapshotRange>& ranges) {
        Vector<FFI::FfiCascadeSnapshotEntry> flat_entries;
        flat_entries.ensure_capacity(entries.size());
        for (auto const& entry : entries) {
            flat_entries.unchecked_append({
                .font = entry.font,
                .range_offset = ranges.size(),
                .range_count = entry.unicode_ranges.size(),
                .pending_face_id = entry.pending_face_id,
                .pending_state = to_underlying(entry.pending_state),
                .source_face_id = entry.source_face_id,
            });
            for (auto const& range : entry.unicode_ranges)
                ranges.append({ range.min_code_point(), range.max_code_point() });
        }
        return flat_entries;
    };
    auto entries = flatten(list.snapshot_entries(), ranges);
    auto fallback_entries = flatten(list.snapshot_fallback_entries(), fallback_ranges);

    FFI::FfiCascadeSnapshot snapshot {
        .entries = entries.data(),
        .entry_count = entries.size(),
        .ranges = ranges.data(),
        .range_count = ranges.size(),
        .fallback_entries = fallback_entries.data(),
        .fallback_entry_count = fallback_entries.size(),
        .fallback_ranges = fallback_ranges.data(),
        .fallback_range_count = fallback_ranges.size(),
        .last_resort_font = list.last_resort_font(),
        .system_fallback_features = nullptr,
        .system_fallback_feature_count = 0,
        .system_fallback_point_size = 0,
        .system_fallback_weight = 0,
        .system_fallback_width = 0,
        .system_fallback_slope = 0,
        .has_system_fallback = list.system_fallback_request().has_value(),
    };
    if (snapshot.has_system_fallback) {
        // The system fallback matches against the request of the cascade.
        auto const& request = *list.system_fallback_request();
        snapshot.system_fallback_features = reinterpret_cast<FFI::FfiShapeFeature const*>(request.shape_features.data());
        snapshot.system_fallback_feature_count = request.shape_features.size();
        snapshot.system_fallback_point_size = request.point_size;
        snapshot.system_fallback_weight = request.weight;
        snapshot.system_fallback_width = request.width;
        snapshot.system_fallback_slope = request.slope;
    }
    callback(snapshot);
}

void FontCascadeList::freeze() const
{
    VERIFY(!m_frozen_list);
    with_flat_snapshot(*this, [&](FFI::FfiCascadeSnapshot const& snapshot) {
        m_frozen_list = FFI::ladybird_gfx_frozen_font_list_build(&snapshot);
    });
}

bool FontCascadeList::equals(FontCascadeList const& other) const
{
    if (m_frozen_list && other.m_frozen_list)
        return FFI::ladybird_gfx_frozen_font_lists_equal(m_frozen_list, other.m_frozen_list);
    if (!m_pending_faces.is_empty() || !other.m_pending_faces.is_empty())
        return false;
    if (m_fonts.size() != other.m_fonts.size())
        return false;
    for (size_t i = 0; i < m_fonts.size(); ++i) {
        // NB: Two entries with the same font but different Unicode ranges pick different code points.
        if (m_fonts[i].font != other.m_fonts[i].font || m_fonts[i].range_data != other.m_fonts[i].range_data)
            return false;
    }
    return true;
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
void ladybird_gfx_cascade_snapshot(void const*, void*, void (*)(void*, Gfx::FFI::FfiCascadeSnapshot const*));
u8 ladybird_gfx_pending_face_resolve(u64);
void const* ladybird_gfx_pending_face_resolved_font(u64);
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

// Gives the cascade as it is now to `visit`, as flat arrays that are live for the call.
extern "C" void ladybird_gfx_cascade_snapshot(void const* list, void* context, void (*visit)(void*, Gfx::FFI::FfiCascadeSnapshot const*))
{
    VERIFY(list);
    Gfx::with_flat_snapshot(*static_cast<Gfx::FontCascadeList const*>(list), [&](Gfx::FFI::FfiCascadeSnapshot const& snapshot) {
        visit(context, &snapshot);
    });
}

// Asks the document for the load of the face, and gives the state of the face, or 3 for a face that is gone.
extern "C" u8 ladybird_gfx_pending_face_resolve(u64 id)
{
    auto face = Gfx::FontCascadeList::PendingFace::with_id(id);
    return face ? to_underlying(face->resolve()) : 3;
}

extern "C" void const* ladybird_gfx_pending_face_resolved_font(u64 id)
{
    auto face = Gfx::FontCascadeList::PendingFace::with_id(id);
    return face ? face->resolved_font() : nullptr;
}
