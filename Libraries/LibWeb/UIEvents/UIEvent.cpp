/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/UIEvents/UIEvent.h>

namespace Web::UIEvents {

// Laid out as UserInputEventData in Bindings/Rust/src/ui_events/ui_event.rs.
struct UserInputEventData {
    UIEventData ui_event;
    FlatPtr input_type_name;
};

// Called by Bindings/Rust/src/ui_events/ui_event.rs.
extern "C" void web_ui_events_prepare_user_input_event(DOM::Node* target, DOM::RustFFI::UserInputEventType, DOM::RustFFI::InputType, bool is_activation_triggering_input_event, UserInputEventData*);

UIEventData ui_event_data(Utf16FlyString const& type, UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return {
        .type = type.raw_identity(),
        .time_stamp = time_stamp,
        .view = event_init.view,
        .detail = event_init.detail,
        .bubbles = event_init.bubbles,
        .cancelable = event_init.cancelable,
        .composed = event_init.composed,
    };
}

static Utf16FlyString const& user_input_event_type(DOM::RustFFI::UserInputEventType type)
{
    using Type = DOM::RustFFI::UserInputEventType;
    switch (type) {
    case Type::Keydown:
        return EventNames::keydown;
    case Type::Keypress:
        return EventNames::keypress;
    case Type::Keyup:
        return EventNames::keyup;
    case Type::TextInput:
        return EventNames::textInput;
    case Type::BeforeInput:
        return EventNames::beforeinput;
    case Type::Input:
        return HTML::EventNames::input;
    case Type::CompositionStart:
        return EventNames::compositionstart;
    case Type::CompositionUpdate:
        return EventNames::compositionupdate;
    case Type::CompositionEnd:
        return EventNames::compositionend;
    }
    VERIFY_NOT_REACHED();
}

void web_ui_events_prepare_user_input_event(DOM::Node* target, DOM::RustFFI::UserInputEventType type, DOM::RustFFI::InputType input_type, bool is_activation_triggering_input_event, UserInputEventData* data)
{
    using Type = DOM::RustFFI::UserInputEventType;
    auto& document = target->document();
    UIEventInit event_init;
    event_init.bubbles = true;
    // https://w3c.github.io/uievents/#event-type-compositionstart
    //   Bubbles: Yes, Cancelable: Yes
    // https://w3c.github.io/uievents/#event-type-compositionupdate
    //   Bubbles: Yes, Cancelable: No
    // https://w3c.github.io/uievents/#event-type-compositionend
    //   Bubbles: Yes, Cancelable: No
    event_init.cancelable = type != Type::Input && type != Type::CompositionUpdate && type != Type::CompositionEnd;
    // INTEROP: Other browsers also mark composition events as composed. So, they cross shadow boundaries, like the
    //          keyboard events they accompany.
    event_init.composed = true;
    if (type == Type::TextInput || type == Type::CompositionStart || type == Type::CompositionUpdate || type == Type::CompositionEnd)
        event_init.view = document.navigable()->active_window_proxy();
    *data = {
        .ui_event = ui_event_data(user_input_event_type(type), event_init, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document))),
        .input_type_name = type == DOM::RustFFI::UserInputEventType::BeforeInput ? InputTypes::input_type_name(input_type) : 0,
    };

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
    // When a user interaction causes firing of an activation triggering input event in a Document document, the user
    // agent must perform the following activation notification steps before dispatching the event:
    if (is_activation_triggering_input_event)
        HTML::Window::run_activation_notification_steps(document);
}

}
