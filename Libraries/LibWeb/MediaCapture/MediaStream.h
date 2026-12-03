/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/MediaStream.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::MediaCapture {

// https://w3c.github.io/mediacapture-main/#mediastream
// MediaStream is implemented in Bindings/Rust/src/media_capture/media_stream.rs.
class WEB_API MediaStream final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaStream, media_stream)

public:
    [[nodiscard]] static GC::Ref<MediaStream> create();
    // Used when wrapping a remote stream-id from the WebRTC client (e.g. SFU-assigned msid)
    // so JS-side bookkeeping that maps stream.id -> user lines up with what the peer sent.
    [[nodiscard]] static GC::Ref<MediaStream> create_with_id(Utf16String id);

    // Told when tracks join or leave the stream, by whatever renders it.
    class Observer : public Weakable<Observer> {
    public:
        virtual ~Observer() = default;
        virtual void media_stream_tracks_changed() = 0;
    };
    void add_observer(Observer&);
    void remove_observer(Observer&);

    Utf16String id() const;

    GC::RootVector<GC::Ref<MediaStreamTrack>> get_audio_tracks() const;
    GC::RootVector<GC::Ref<MediaStreamTrack>> get_tracks() const;

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    void add_track(GC::Ref<MediaStreamTrack>);
    // https://w3c.github.io/mediacapture-main/#dfn-add-a-track
    void add_a_track(GC::Ref<MediaStreamTrack>);
    // https://w3c.github.io/mediacapture-main/#dfn-remove-a-track
    void remove_a_track(GC::Ref<MediaStreamTrack>);

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-active
    bool active() const;
};

}
