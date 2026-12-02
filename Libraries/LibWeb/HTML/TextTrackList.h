/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/TextTrackList.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#texttracklist
class TextTrackList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(TextTrackList, text_track_list)

public:
    // Creates a list of text tracks, which is that of the media element if one is given.
    [[nodiscard]] static GC::Ref<TextTrackList> create(GC::Ptr<HTMLMediaElement> = {});

    GC::Ref<DOM::EventTarget> event_target() const;

    void add_track(GC::Ref<TextTrack>);
    void remove_track(GC::Ref<TextTrack>);

    size_t length() const;
    GC::Ref<TextTrack> item(size_t index) const;
};

}
