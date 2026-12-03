/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::UIEvents {

// InputEvent (https://w3c.github.io/uievents/#inputevent) is implemented in Rust
// (Bindings/Rust/src/ui_events/input_event.rs). C++ creates the input events it fires as the Bindings::RustUIEvent
// that such an object owns.

struct InputEventOptions {
    bool cancelable { false };
    Optional<Utf16String> data;
    bool is_composing { false };
    Utf16FlyString input_type;
};

// An input event from the platform, which bubbles and is composed, and which is cancelable if it is a beforeinput
// event.
WEB_API GC::Ref<DOM::Event> create_input_event_from_platform_event(Utf16FlyString const& type, InputEventOptions const&, ReadonlySpan<GC::Ref<DOM::StaticRange>> target_ranges = {}, HighResolutionTime::DOMHighResTimeStamp = 0);

}
