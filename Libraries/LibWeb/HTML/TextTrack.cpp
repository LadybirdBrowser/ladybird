/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/TextTrack.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track.rs.
GC::Cell* web_rust_text_track_event_target(void* track);
}

static void* to_abi(TextTrack const* track)
{
    return const_cast<TextTrack*>(track);
}

GC::Ref<DOM::EventTarget> TextTrack::event_target() const
{
    return static_cast<DOM::EventTarget&>(*web_rust_text_track_event_target(to_abi(this)));
}

}
