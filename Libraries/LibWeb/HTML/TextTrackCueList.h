/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/TextTrackCueList.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#texttrackcuelist
class TextTrackCueList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(TextTrackCueList, text_track_cue_list)

public:
    enum class Subset {
        All,
        Active,
    };

    [[nodiscard]] static GC::Ref<TextTrackCueList> create(GC::Ref<TextTrack>, Subset);
};

}
