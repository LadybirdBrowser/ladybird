/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/UIEvents/UIEvent.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#interface-focusevent
// FocusEvent is implemented in Rust (Bindings/Rust/src/ui_events/focus_event.rs). C++ creates the events it fires as the UIEvent that
// a FocusEvent owns.
WEB_API GC::Ref<DOM::Event> create_focus_event(Utf16FlyString const& type, UIEventInit const&, GC::Ptr<DOM::EventTarget> related_target, HighResolutionTime::DOMHighResTimeStamp);

}
