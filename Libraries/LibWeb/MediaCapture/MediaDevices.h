/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::MediaCapture {

// https://w3c.github.io/mediacapture-main/#mediadevices
// MediaDevices is implemented in Bindings/Rust/src/media_capture/media_devices.rs.
class MediaDevices final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaDevices, media_devices)

public:
    [[nodiscard]] static GC::Ref<MediaDevices> create(HTML::Window&);

    HTML::Window& window() const;

    // Ends every live track whose device the document may no longer use: the microphone's, the camera's, or both. A
    // track of a display is held to no permission.
    void end_tracks_without_permission();
    void track_was_cloned(MediaStreamTrack& clone);
    void track_source_ended(MediaStreamTrack&);
    // getUserMedia() waits while the page lacks system focus, and the Window sees no event when that changes.
    void system_focus_changed();
    // Whether a track of the camera, the microphone or a display is live.
    bool is_capturing() const;
    void stop_all_sources();
};

}
