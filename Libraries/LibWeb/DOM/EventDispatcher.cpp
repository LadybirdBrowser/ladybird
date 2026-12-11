/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Optional.h>
#include <AK/TypeCasts.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/EventTiming/EventTiming.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/Touch.h>

namespace Web::DOM {

// Defined in Bindings/Rust/src/dom/event_handlers.rs.
extern "C" WebIDL::CallbackType* web_dom_create_event_handler_listener_callback(WebIDL::CallbackType* event_handler_value, HTML::EnvironmentSettingsObject*, Bindings::WrapperWorld* other_world);

// NB: Steps 6 to 15 of inner invoke, which the dispatch in libweb_rust calls through its event hooks, and which the Rust
//     bindings implement in Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" bool web_dom_run_listener(Event*, void* callback, bool invocation_target_in_shadow_tree, bool passive);

// NB: Steps 1 and 2 of the event timing modifications of dispatch, and finalizing event timing, which the dispatch in
//     libweb_rust calls through its event hooks, and which the Rust bindings implement in
//     Libraries/LibWeb/Bindings/Rust/src/event_timing/event_timing.rs.
extern "C" void* web_dom_initialize_event_timing(Event*, EventTarget* window, double processing_start);
extern "C" void web_dom_finalize_event_timing(void* timing_entry, Event*, EventTarget* relevant_global, EventTarget* target, double processing_end);

// NB: The trusted events of user input that libweb_rust fires, which it creates through its event hooks, and which the
//     Rust bindings create in Libraries/LibWeb/Bindings/Rust/src/ui_events.
extern "C" Event* web_dom_create_keyboard_event(Node* target, RustFFI::PlatformKeyboardEvent const*);
extern "C" Event* web_dom_create_text_input_event(Node* target, size_t data);
extern "C" Event* web_dom_create_beforeinput_event(Node* target, RustFFI::PlatformInputEvent*);
extern "C" Event* web_dom_create_input_event(Node* target, size_t input_type, bool has_data, size_t data);

// NB: The focus events that libweb_rust fires, which the Rust bindings create in
//     Libraries/LibWeb/Bindings/Rust/src/ui_events/focus_event.rs.
extern "C" Event* web_dom_create_focus_event(Node* target, RustFFI::FocusEventType, Node* related_target, EventTarget** window);

// NB: Step 13 of inner invoke, which the Rust bindings implement in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" bool web_dom_invoke_event_listener(WebIDL::CallbackType&, Event&);

// NB: Whether the listener's callback is of the wrapper world of an event that is for one world, given the object of
//     the interface implemented in Rust that owns the event, which the Rust bindings find the world in, in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" bool web_dom_listener_is_of_world_of_event(WebIDL::CallbackType&, Bindings::RustInterfaceCell* error_event, Bindings::RustInterfaceCell* promise_rejection_event);

// https://dom.spec.whatwg.org/#concept-event-listener-invoke
// Steps 8 to 15 of https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, for the Rust bindings, which ran
// steps 6 and 7 in Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs and call this where
// listenerGlobal is a Window, given as listener_global, or where event's currentTarget is a node, or where its relevant
// global object is a Window, given as non_node_target_global. Returns whether the callback threw.
extern "C" bool web_dom_run_listener_with_window(Event&, WebIDL::CallbackType&, EventTarget* listener_global, Bindings::WrapperWorld* listener_world, EventTarget* non_node_target_global, bool invocation_target_in_shadow_tree, bool passive);
bool web_dom_run_listener_with_window(Event& event, WebIDL::CallbackType& callback, EventTarget* listener_global, Bindings::WrapperWorld* listener_world, EventTarget* non_node_target_global, bool invocation_target_in_shadow_tree, bool passive)
{
    // NB: Step 6 for a node: targetGlobal is event's currentTarget's node document's relevant global object.
    auto* target_global = non_node_target_global;
    if (auto* current_target_node = as_if<Node>(event.current_target().ptr()))
        target_global = current_target_node->document().relevant_global_event_target().ptr();

    auto* listener_window = static_cast<HTML::Window*>(listener_global);

    // 8. If targetGlobal or listenerGlobal is a Window object whose associated Document is not fully active, then
    //    continue.
    if (listener_window && !listener_window->associated_document().is_fully_active())
        return false;
    // NB: Mostly, targetGlobal is listenerGlobal, which was just checked.
    if (target_global != listener_window) {
        if (auto* target_window = as_if<HTML::Window>(target_global); target_window && !target_window->associated_document().is_fully_active())
            return false;
    }

    // 9. Let currentEvent be undefined.
    Event* current_event = nullptr;

    // 10. If listenerGlobal is a Window object:
    // NB: Each world has a current event of its own, see Window::m_current_event_of_other_worlds.
    if (listener_window) {
        // 1. Set currentEvent to listenerGlobal's current event.
        current_event = listener_window->current_event(*listener_world);

        // 2. If invocationTargetInShadowTree is false, then set listenerGlobal's current event to event.
        if (!invocation_target_in_shadow_tree)
            listener_window->set_current_event(*listener_world, &event);
    }

    // 11. If listener’s passive is true, then set event’s in passive listener flag.
    if (passive)
        event.set_in_passive_listener(true);

    // FIXME: 12. If listenerGlobal is a Window object, then record timing info for event listener given event and listener.

    // 13. Call a user object’s operation with listener’s callback, "handleEvent", « event », and event’s currentTarget attribute value.
    // If this throws an exception, then:
    //     1. Report exception for listener’s callback’s corresponding JavaScript object’s associated realm’s global object.
    //     2. Set legacyOutputDidListenersThrowFlag if given. (Only used by IndexedDB currently)
    // NB: The Rust bindings do step 1, and the dispatch in libweb_rust step 2, given whether the callback threw.
    bool threw = web_dom_invoke_event_listener(callback, event);

    // 14. Unset event’s in passive listener flag.
    event.set_in_passive_listener(false);

    // 15. If listenerGlobal is a Window object, then set listenerGlobal's current event to currentEvent.
    if (listener_window)
        listener_window->set_current_event(*listener_world, current_event);

    return threw;
}

// The callbacks of the dispatch in libweb_rust, see Rust/src/dom/dispatch.rs.
struct RustEventHooks {
    static bool listener_is_of_world_of_event(Event* event, DOMEventListener* listener)
    {
        auto* error_event = event->rust_event_owner(Bindings::InterfaceName::ErrorEvent);
        auto* promise_rejection_event = error_event ? nullptr : event->rust_event_owner(Bindings::InterfaceName::PromiseRejectionEvent);
        return web_dom_listener_is_of_world_of_event(listener->callback->callback(), error_event, promise_rejection_event);
    }

    static void event_listener_list_changed(EventTarget* target, u8 steps)
    {
        target->run_event_listener_list_changed_steps(steps);
    }

    static void set_event_type(Event* event, size_t type)
    {
        event->set_type(Utf16FlyString::from_raw(type));
    }

    static EventTarget* get_the_parent(EventTarget* target, Event* event)
    {
        return target->get_parent(*event);
    }

    static bool has_activation_behavior(EventTarget* target)
    {
        return target->has_activation_behavior();
    }

    static bool is_disabled_form_control(EventTarget* target)
    {
        return as<Element>(*target).is_disabled_form_control();
    }

    static void set_touch_target_list(Event* event, ReadonlySpan<GC::Member<EventTarget>> touch_targets)
    {
        event->set_touch_target_list(touch_targets);
        UIEvents::retarget_touch_lists(*event);
    }

    static void set_target_of_coalesced_events(Event* event)
    {
        UIEvents::set_target_of_coalesced_events(*event);
    }

    static void run_activation_behavior(Event* event, EventTarget* activation_target)
    {
        activation_target->activation_behavior(*event);
    }

    // Steps 4 and 5 of https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
    static DOMEventListener* create_event_handler_listener(EventTarget* target, size_t name, void* raw_value, void* other_world)
    {
        // 4. Let callback be the result of creating a Web IDL EventListener instance representing a reference to a
        //    function of one argument that executes the steps of the event handler processing algorithm, given
        //    eventTarget, name, and its argument.
        // NB: The Rust bindings create the callback, in Libraries/LibWeb/Bindings/Rust/src/dom/event_handlers.rs, in the
        //     realm of the event handler's value if that is a callback, and otherwise in the realm of the relevant settings
        //     object of the document of eventTarget, an element or a Window, whose handler is uncompiled.
        auto* value = static_cast<WebIDL::CallbackType*>(raw_value);
        HTML::EnvironmentSettingsObject* settings_object = nullptr;
        if (!value) {
            if (auto* node = as_if<Node>(*target))
                settings_object = &node->document().relevant_settings_object();
            else
                settings_object = &as<HTML::Window>(*target).associated_document().relevant_settings_object();
        }
        auto& callback = *web_dom_create_event_handler_listener_callback(value, settings_object, static_cast<Bindings::WrapperWorld*>(other_world));

        // 5. Let listener be a new event listener whose type is the event handler event type corresponding to
        //    eventHandler and callback is callback.
        auto listener = GC::Heap::the().allocate<DOMEventListener>();
        listener->type = Utf16FlyString::from_raw(name);
        listener->callback = IDLEventListener::create(callback);
        return listener.ptr();
    }

    static bool inline_event_handler_is_blocked(Node* element, size_t value)
    {
        auto blocked = ContentSecurityPolicy::should_elements_inline_type_behavior_be_blocked_by_content_security_policy(
                           as<Element>(*element),
                           ContentSecurityPolicy::Directives::Directive::InlineType::ScriptAttribute,
                           Utf16String::from_raw(value))
            == ContentSecurityPolicy::Directives::Directive::Result::Blocked;
        if (blocked)
            dbgln("EventTarget: Refusing to add inline event handler as it violates the Content Security Policy.");
        return blocked;
    }

    static EventTarget* window_of_document(Node* document, RustFFI::WindowOfDocument which)
    {
        auto& node_document = as<Document>(*document);
        if (which == RustFFI::WindowOfDocument::IfActive && !node_document.is_active())
            return nullptr;
        return node_document.window().ptr();
    }
    static size_t legacy_event_type(size_t event_type)
    {
        auto type = Utf16FlyString::from_raw(event_type);
        if (type == HTML::EventNames::animationend)
            return HTML::EventNames::webkitAnimationEnd.raw_identity();
        if (type == HTML::EventNames::animationiteration)
            return HTML::EventNames::webkitAnimationIteration.raw_identity();
        if (type == HTML::EventNames::animationstart)
            return HTML::EventNames::webkitAnimationStart.raw_identity();
        if (type == HTML::EventNames::transitionend)
            return HTML::EventNames::webkitTransitionEnd.raw_identity();
        // NB: The legacy type of a trusted wheel event, which the dispatch in libweb_rust asks for no other type.
        static NeverDestroyed<Utf16FlyString> mousewheel_event_type { "mousewheel"_utf16_fly_string };
        return mousewheel_event_type->raw_identity();
    }

    static void note_dispatched_scroll_event(EventTarget* target)
    {
        if (auto* window = EventTiming::relevant_window_of_event_target(*target))
            window->set_has_dispatched_scroll_event();
    }

    // https://dom.spec.whatwg.org/#concept-event-create
    static Event* create_event(Node* target, size_t type, u8 init)
    {
        return Event::create(HTML::relevant_settings_object(*target), Utf16FlyString::from_raw(type),
            EventInit {
                .bubbles = (init & RustFFI::EVENT_INIT_BUBBLES) != 0,
                .cancelable = (init & RustFFI::EVENT_INIT_CANCELABLE) != 0,
                .composed = (init & RustFFI::EVENT_INIT_COMPOSED) != 0,
            })
            .ptr();
    }

    static double event_timing_clock(EventTarget* target, EventTarget* clock_window, EventTarget** relevant_window)
    {
        auto* window = EventTiming::relevant_window_of_event_target(*target);
        *relevant_window = window;
        auto* clock = clock_window ? &as<HTML::Window>(*clock_window) : window;
        return clock ? HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*clock)) : 0;
    }
};

static constexpr RustFFI::EventHooks s_rust_event_hooks {
    .run_listener = web_dom_run_listener,
    .listener_is_of_world_of_event = RustEventHooks::listener_is_of_world_of_event,
    .event_listener_list_changed = RustEventHooks::event_listener_list_changed,
    .set_event_type = RustEventHooks::set_event_type,
    .get_the_parent = RustEventHooks::get_the_parent,
    .has_activation_behavior = RustEventHooks::has_activation_behavior,
    .is_disabled_form_control = RustEventHooks::is_disabled_form_control,
    .set_touch_target_list = RustEventHooks::set_touch_target_list,
    .set_target_of_coalesced_events = RustEventHooks::set_target_of_coalesced_events,
    .run_activation_behavior = RustEventHooks::run_activation_behavior,
    .create_event_handler_listener = RustEventHooks::create_event_handler_listener,
    .inline_event_handler_is_blocked = RustEventHooks::inline_event_handler_is_blocked,
    .window_of_document = RustEventHooks::window_of_document,
    .legacy_event_type = RustEventHooks::legacy_event_type,
    .note_dispatched_scroll_event = RustEventHooks::note_dispatched_scroll_event,
    .event_timing_clock = RustEventHooks::event_timing_clock,
    .initialize_event_timing = web_dom_initialize_event_timing,
    .finalize_event_timing = web_dom_finalize_event_timing,
    .create_keyboard_event = web_dom_create_keyboard_event,
    .create_text_input_event = web_dom_create_text_input_event,
    .create_beforeinput_event = web_dom_create_beforeinput_event,
    .create_input_event = web_dom_create_input_event,
    .create_event = RustEventHooks::create_event,
    .create_focus_event = web_dom_create_focus_event,
};

static struct RustEventHooksRegistration {
    RustEventHooksRegistration() { RustFFI::rust_dom_register_event_hooks(&s_rust_event_hooks); }
} s_rust_event_hooks_registration;

// https://dom.spec.whatwg.org/#concept-event-dispatch
bool EventDispatcher::dispatch(GC::Ref<EventTarget> target, Event& event, bool legacy_target_override)
{
    bool legacy_output_did_listeners_throw = false;
    return dispatch(target, event, legacy_target_override, legacy_output_did_listeners_throw);
}

// https://dom.spec.whatwg.org/#concept-event-dispatch
bool EventDispatcher::dispatch(GC::Ref<EventTarget> target, Event& event, bool legacy_target_override, bool& legacy_output_did_listeners_throw)
{
    // 2. Let targetOverride be target, if legacy target override flag is not given, and target's associated Document
    //    otherwise. [HTML]
    // NOTE: legacy target override flag is only used by HTML and only when target is a Window object.
    GC::Ref<EventTarget> target_override = legacy_target_override ? GC::Ref<EventTarget> { as<HTML::Window>(*target).associated_document() } : target;

    // NB: libweb_rust runs the other steps, see Rust/src/dom/dispatch.rs, given which of the interfaces that the steps
    //     treat apart the event implements.
    auto kind = event.is_pointer_event() ? RustFFI::EventKind::PointerEvent : event.is_mouse_event() ? RustFFI::EventKind::MouseEvent
                                                                                                     : RustFFI::EventKind::Other;
    return RustFFI::rust_dom_dispatch(&event, target.ptr(), target_override.ptr(), kind, &legacy_output_did_listeners_throw);
}

// The "get the parent" of target given event, which is not being dispatched, as it would be if origin were the
// invocation target of the first item of event's path.
// https://dom.spec.whatwg.org/#get-the-parent
EventTarget* get_the_parent(EventTarget& target, Event const& event, EventTarget& origin)
{
    return const_cast<EventTarget*>(RustFFI::rust_dom_get_the_parent(&event, &target, &origin, event.type() == HTML::EventNames::load));
}

}
