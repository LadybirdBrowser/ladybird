/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#interface-mouseevent
// PointerEvent, WheelEvent and DragEvent inherit from it. Implemented in Bindings/Rust/src/ui_events/mouse_event.rs.

// https://w3c.github.io/pointerevents/#dom-pointerevent-pointerid
// The mouse is the one pointer there is, and this is its id in every pointer event of it.
constexpr WebIDL::Long mouse_pointer_id = 0;

// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-click-event
WEB_API void fire_a_click_event(DOM::Element& target);

}
