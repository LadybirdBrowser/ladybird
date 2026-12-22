/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/MediaSession.h>
#include <LibWebCommon/MediaSession/MediaSessionState.h>

namespace Web::MediaSession {

// https://w3c.github.io/mediasession/#mediasession
// MediaSession is implemented in Bindings/Rust/src/media_session/media_session.rs.
class MediaSession final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaSession, media_session)

public:
    static GC::Ref<MediaSession> of_window(HTML::Window&);

    GC::Ptr<MediaMetadata> metadata() const;
    Bindings::MediaSessionPlaybackState playback_state() const;
    Optional<MediaSessionPositionState> position_state() const;
    // The handler of the action in the supported media session actions, if any.
    GC::Ptr<WebIDL::CallbackType> action_handler(Bindings::MediaSessionAction) const;

    // The members of a MediaSessionActionDetails, each with whether it is present. Bindings/Rust/src/media_session
    // shares this layout.
    struct ActionDetails {
        Bindings::MediaSessionAction action;
        bool has_seek_offset;
        bool has_seek_time;
        bool has_fast_seek;
        bool fast_seek;
        double seek_offset;
        double seek_time;
    };
    void run_action_handler(ActionDetails const&) const;
    static Utf16String action_to_string(Bindings::MediaSessionAction);
    // The actions of the supported media session actions.
    Vector<Bindings::MediaSessionAction> supported_actions() const;
};

}
