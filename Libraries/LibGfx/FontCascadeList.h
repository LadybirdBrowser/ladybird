/*
 * Copyright (c) 2023-2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Font/Font.h>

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

// The cascade of fonts that a font request resolves to. A pointer to it is the font list of libgfx_rust itself, which
// counts its references, and which styles hold. Only Rust makes one.
class FontCascadeList {
    AK_MAKE_NONCOPYABLE(FontCascadeList);
    AK_MAKE_NONMOVABLE(FontCascadeList);

public:
    // NB: This is a live lookup, which loads no face.
    Gfx::Font const& first_available_font() const;

    // The `index`th font of the cascade that is not a pending face, or null past the last.
    Font const* font_at(size_t index) const;

    void ref() const;
    void unref() const;

    FontCascadeList() = delete;
    ~FontCascadeList() = delete;
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::FontCascadeList> = true;
