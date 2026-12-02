/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/AudioTrackList.h>
#include <LibWeb/HTML/AudioTrack.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#audiotracklist
class AudioTrackList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(AudioTrackList, audio_track_list)

public:
    // Creates a list of audio tracks, which is that of the media element if one is given.
    [[nodiscard]] static GC::Ref<AudioTrackList> create(GC::Ptr<HTMLMediaElement> = {});

    GC::Ref<DOM::EventTarget> event_target() const;

    void add_track(GC::Ref<AudioTrack>);
    bool remove_track(AudioTrack&);
    void remove_all_tracks();

    size_t length() const;
    GC::Ref<AudioTrack> item(size_t index) const;
    bool has_enabled_track() const;
};

}
