/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/TextTrack.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

using TextTrackKind = Bindings::TextTrackKind;
using TextTrackMode = Bindings::TextTrackMode;

// https://html.spec.whatwg.org/multipage/media.html#texttrack
class TextTrack final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(TextTrack, text_track)

public:
    // https://html.spec.whatwg.org/multipage/media.html#text-track-readiness-state
    enum class ReadinessState : u8 {
        NotLoaded,
        Loading,
        Loaded,
        FailedToLoad,
    };

    // Creates a text track, which corresponds to the track element if one is given.
    [[nodiscard]] static GC::Ref<TextTrack> create(GC::Ptr<HTMLTrackElement> = {});

    GC::Ref<DOM::EventTarget> event_target() const;

    ReadinessState readiness_state() const;
};

}
