/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#interface-uievent
// Implemented in Bindings/Rust/src/ui_events/ui_event.rs.

// https://w3c.github.io/uievents/#dictdef-uieventinit
struct UIEventInit : public DOM::EventInit {
    GC::Ptr<HTML::WindowProxy> view {};
    int detail { 0 };
};

// Laid out as UIEventData in Bindings/Rust/src/ui_events/ui_event.rs.
struct UIEventData {
    FlatPtr type { 0 };
    HighResolutionTime::DOMHighResTimeStamp time_stamp { 0 };
    GC::Ptr<HTML::WindowProxy> view;
    i32 detail { 0 };
    bool bubbles { false };
    bool cancelable { false };
    bool composed { false };
};

// NB: The data borrows the type.
UIEventData ui_event_data(Utf16FlyString const& type, UIEventInit const&, HighResolutionTime::DOMHighResTimeStamp);

}
