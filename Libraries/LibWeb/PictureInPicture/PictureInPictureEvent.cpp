/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/PictureInPicture/PictureInPictureEvent.h>
#include <LibWeb/PictureInPicture/PictureInPictureWindow.h>

namespace Web::PictureInPicture {

extern "C" {
// Defined in Bindings/Rust/src/picture_in_picture/picture_in_picture_event.rs.
DOM::Event* web_rust_picture_in_picture_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr event_name, bool bubbles, bool cancelable, bool composed, PictureInPictureWindow* window);
}

GC::Ref<DOM::Event> create_picture_in_picture_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& event_name, DOM::EventInit const& event_init, PictureInPictureWindow& window)
{
    return *web_rust_picture_in_picture_event_create(time_stamp, event_name.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed, &window);
}

}
