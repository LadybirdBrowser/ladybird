/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/AudioTrack.h>
#include <LibWeb/HTML/MediaTrackBase.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#audiotrack
class AudioTrack final : public MediaTrackBase {
    WEB_RUST_INTERFACE(AudioTrack, audio_track)

public:
    [[nodiscard]] static GC::Ref<AudioTrack> create(GC::Ref<HTMLMediaElement>, MediaClient::Track const&);

    bool enabled() const;
    void set_enabled(bool);
};

}
