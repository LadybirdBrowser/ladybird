/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/UIEvents/MouseEvent.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/platform_event.rs.
void web_ui_events_fire_a_click_event(DOM::Node* target);
}

void fire_a_click_event(DOM::Element& target)
{
    web_ui_events_fire_a_click_event(&target);
}

}
