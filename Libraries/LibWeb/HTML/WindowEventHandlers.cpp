/*
 * Copyright (c) 2022-2025, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Gamepad/EventNames.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowEventHandlers.h>

namespace Web::Bindings {

// NB: The event handlers of the mixin on a body or frameset element are those of the window of its node document.
static GC::Ptr<DOM::EventTarget> window_event_handlers_target(DOM::EventTarget& target)
{
    // AD-HOC: This is the window of the node document even where that document is not active, which determining the
    //         target of an event handler has no target for.
    if (auto* element = as_if<HTML::HTMLElement>(target))
        return element->document().window();
    return target;
}

#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)                                      \
    void set_##attribute_name(DOM::EventTarget& target, WebIDL::CallbackType* value) \
    {                                                                                \
        if (auto event_target = window_event_handlers_target(target))                \
            event_target->set_event_handler_attribute(event_name, value);            \
    }                                                                                \
    WebIDL::CallbackType* attribute_name(DOM::EventTarget& target)                   \
    {                                                                                \
        if (auto event_target = window_event_handlers_target(target))                \
            return event_target->event_handler_attribute(event_name);                \
        return nullptr;                                                              \
    }
ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE

}
