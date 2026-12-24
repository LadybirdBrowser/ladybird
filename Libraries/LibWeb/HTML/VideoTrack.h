/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#videotrack
// VideoTrack is implemented in Bindings/Rust/src/html/video_track.rs.
class VideoTrack final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(VideoTrack, video_track)
};

}
