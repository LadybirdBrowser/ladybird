/*
 * Copyright (c) 2023-2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/RefCounted.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/UnicodeRange.h>

namespace Gfx {

enum class EmojiPresentation : u8 {
    Text,
    Emoji,
};

enum class ForcedPresentation : u8 {
    No,
    Yes,
};

struct EmojiPresentationResult {
    EmojiPresentation presentation { EmojiPresentation::Text };
    ForcedPresentation forced { ForcedPresentation::No };
};

EmojiPresentationResult emoji_presentation_for_code_point(u32 code_point, Optional<u32> next_code_point, Optional<u32> code_point_after_next = {});

enum class PendingFontState : u8 {
    Invisible,
    Visible,
    Failed,
};

// Requests the loads that render passes wanted while looking code points up in frozen cascades, and answers how many
// there were. Call this on the document thread once a pass has ended: resolving a face starts its fetch, arms its
// font-display timer and engages the document's load-event delayer.
size_t request_wanted_pending_faces();

// Resolves a pending face by the number the document knows it by, or answers nothing for a face that is gone. The
// document installs it, and live lookups and the loads that render passes want resolve faces through it.
using PendingFaceResolver = Optional<PendingFontState> (*)(u64 face_id);
void set_pending_face_resolver(PendingFaceResolver);

// Makes the font of a pending face once the face has loaded, or answers null.
using PendingFaceFont = Function<RefPtr<Font const>()>;

// The cascade of fonts that a font request resolves to. A pointer to it is the font list of libgfx_rust itself, which
// counts its references, and which styles hold. Only FontCascadeListBuilder::build() makes one.
class FontCascadeList {
    AK_MAKE_NONCOPYABLE(FontCascadeList);
    AK_MAKE_NONMOVABLE(FontCascadeList);

public:
    // NB: This is a live lookup of the first available font, which loads no face.
    Gfx::Font const& first_available_font() const;

    // A frozen lookup, which a render pass makes, reads what the cascade recorded when it was frozen, and only records
    // that it wants a face that still loads. A live lookup asks the document for that face and for the font that it
    // has by now.
    enum class Lookup : u8 {
        Live,
        Frozen,
    };
    // NB: The lookup is in libgfx_rust. This is for the unit tests.
    Gfx::Font const& font_for_code_point(u32 code_point, EmojiPresentationResult = {}, Lookup = Lookup::Live) const;

    bool equals(FontCascadeList const& other) const;

    // Whether loads of the faces this cascade waits on are all that tells it apart from `resolved`, so filling them
    // in makes it select as `resolved` does.
    bool fills_toward(FontCascadeList const& resolved) const;

    // The `index`th font of the cascade that is not a pending face, or null past the last.
    Font const* font_at(size_t index) const;

    void ref() const;
    void unref() const;

    FontCascadeList() = delete;
    ~FontCascadeList() = delete;
};

class FontCascadeListBuilder : public RefCounted<FontCascadeListBuilder> {
public:
    // The style a cascade asks the system fallback for, which the cascade's request decides rather than its fonts, so a
    // face finishing its load does not move it.
    struct SystemFallbackRequest {
        float point_size { 0 };
        u16 weight { 0 };
        u16 width { 0 };
        u8 slope { 0 };
        // The features the cascade's request asks of every font, which a system fallback font applies as well.
        ShapeFeatures shape_features;
        FontVariationSettings variations {};
        float oblique_angle { 14 };
        bool allows_weight_synthesis { true };
        bool allows_style_synthesis { true };
        bool allows_small_caps_synthesis { true };
    };

    static NonnullRefPtr<FontCascadeListBuilder> create()
    {
        return adopt_ref(*new FontCascadeListBuilder());
    }

    bool is_empty() const { return m_fonts.is_empty() && m_pending_faces.is_empty() && !m_last_resort_font; }

    template<typename Callback>
    void for_each_font_entry(Callback callback) const
    {
        for (auto const& font : m_fonts)
            callback(font);
    }

    void add(NonnullRefPtr<Font const> font, Vector<UnicodeRange> unicode_ranges = {});

    // A pending face is resolved by its number only when it is selected for a rendered code point. `state` is the period
    // of its font-display timeline that a frozen lookup renders it in without resolving it.
    void add_pending_face(Vector<UnicodeRange> unicode_ranges, u64 face_id, PendingFontState state, PendingFaceFont font = {});

    enum class FamilyKind : u8 {
        Named,
        Generic,
    };
    void extend(FontCascadeListBuilder&& other, FamilyKind = FamilyKind::Named);

    void extend_fallback(FontCascadeListBuilder const& other);

    // The cascade, which takes over the fonts of the pending faces.
    NonnullRefPtr<FontCascadeList const> build();

    struct Entry {
        NonnullRefPtr<Font const> font;
        // Empty means the entry covers every code point.
        Vector<UnicodeRange> unicode_ranges;
        bool is_generic { false };
    };

    void set_last_resort_font(NonnullRefPtr<Font> font) { m_last_resort_font = move(font); }
    // Has a lookup ask the system fallback, with this request, for a code point that no font of the cascade has.
    void set_system_fallback_request(SystemFallbackRequest request) { m_system_fallback_request = move(request); }

private:
    RefPtr<Font const> m_last_resort_font;
    Vector<Entry> m_fonts;
    Vector<Entry> m_fallback_fonts;
    struct PendingEntry {
        size_t font_index;
        Vector<UnicodeRange> unicode_ranges;
        u64 face_id;
        PendingFontState state;
        PendingFaceFont font;
    };
    Vector<PendingEntry> m_pending_faces;
    Optional<SystemFallbackRequest> m_system_fallback_request;
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::FontCascadeList> = true;
