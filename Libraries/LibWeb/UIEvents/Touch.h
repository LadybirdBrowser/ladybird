/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Touch.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::UIEvents {

// Touch, TouchList and TouchEvent (https://w3c.github.io/touch-events/) are implemented in Rust
// (Bindings/Rust/src/ui_events/touch.rs, touch_list.rs and touch_event.rs).

// The state of a Touch other than its target.
struct TouchData {
    i32 identifier { 0 };
    double screen_x { 0 };
    double screen_y { 0 };
    double client_x { 0 };
    double client_y { 0 };
    double page_x { 0 };
    double page_y { 0 };
    float radius_x { 0 };
    float radius_y { 0 };
    float rotation_angle { 0 };
    float force { 0 };
};

// https://w3c.github.io/touch-events/#touch-interface
class Touch final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Touch, touch)

public:
    [[nodiscard]] static GC::Ref<Touch> create(GC::Ref<DOM::EventTarget>, TouchData const&);

    GC::Ref<DOM::EventTarget> target() const;
    TouchData data() const;
};

// https://w3c.github.io/touch-events/#touchevent-interface
// A touch event from the platform, which bubbles and is composed, with the modifier keys of UIEvents::KeyModifier.
GC::Ref<DOM::Event> create_touch_event(Utf16FlyString const& type, bool cancelable, GC::Ptr<HTML::WindowProxy>, unsigned modifiers, ReadonlySpan<GC::Ref<Touch>> touches, ReadonlySpan<GC::Ref<Touch>> target_touches, ReadonlySpan<GC::Ref<Touch>> changed_touches, HighResolutionTime::DOMHighResTimeStamp);

// A TouchEvent with no type and no touches, for createEvent().
GC::Ref<DOM::Event> create_touch_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp);

// Retargets the touch lists of the event, if it is a touch event, to its touch target list.
void retarget_touch_lists(DOM::Event&);

}
