/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWeb/UIEvents/UIEvent.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#textevent
// TextEvent is implemented in Rust (Bindings/Rust/src/ui_events/text_event.rs). C++ creates the events it fires as the UIEvent that
// a TextEvent owns.
GC::Ref<DOM::Event> create_text_event(Utf16FlyString const& type, UIEventInit const&, Utf16String const& data, HighResolutionTime::DOMHighResTimeStamp);

}
