/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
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

    // https://w3c.github.io/mediacapture-main/#dom-mediastream-addtrack
    void add_track(GC::Ref<MediaStreamTrack>);
};

}
