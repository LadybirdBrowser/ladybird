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

// NB: Step 13 of inner invoke, which the Rust bindings implement in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" bool web_dom_invoke_event_listener(WebIDL::CallbackType&, Event&);

// NB: targetGlobal of inner invoke for an event whose currentTarget is not a node, if it is a Window: the
//     currentTarget's relevant global object. The Rust bindings find it in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" EventTarget* web_dom_current_target_global(WebIDL::CallbackType&, Event&);

// NB: Whether the listener's callback is of the wrapper world of an event that is for one world, given the object of
//     the interface implemented in Rust that owns the event, which the Rust bindings find the world in, in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event_listener_invocation.rs.
extern "C" bool web_dom_listener_is_of_world_of_event(WebIDL::CallbackType&, Bindings::RustInterfaceCell* error_event, Bindings::RustInterfaceCell* promise_rejection_event);

// https://dom.spec.whatwg.org/#concept-event-listener-invoke
static Optional<Utf16FlyString> legacy_event_type_for_event_type(Utf16FlyString const& event_type)
{
    if (event_type == HTML::EventNames::animationend)
        return HTML::EventNames::webkitAnimationEnd;
    if (event_type == HTML::EventNames::animationiteration)
        return HTML::EventNames::webkitAnimationIteration;
    if (event_type == HTML::EventNames::animationstart)
        return HTML::EventNames::webkitAnimationStart;
    if (event_type == HTML::EventNames::transitionend)
        return HTML::EventNames::webkitTransitionEnd;
    // INTEROP: Other browsers use mousewheel as the legacy event type for trusted wheel events.
    if (event_type == UIEvents::EventNames::wheel) {
        static NeverDestroyed<Utf16FlyString> mousewheel_event_type { "mousewheel"_utf16_fly_string };
        return *mousewheel_event_type;
    }
    return {};
}

// Steps 6 to 15 of https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, which inner invoke in libweb_rust
// runs for each listener it gets to, after steps 1 to 5.
static void run_listener(Event& event, DOMEventListener& listener, bool invocation_target_in_shadow_tree, bool& legacy_output_did_listeners_throw)
{
    auto& callback = listener.callback->callback();

    // 6. Let targetGlobal be event's currentTarget's node document's relevant global object if event's currentTarget
    //    is a node; otherwise event's currentTarget's relevant global object.
    auto* current_target_node = as_if<Node>(event.current_target().ptr());
    auto* target_global = current_target_node
        ? current_target_node->document().relevant_global_event_target().ptr()
        : web_dom_current_target_global(callback, event);

    // 7. Let listenerGlobal be listener callback's associated realm's global object.
    auto* listener_window = Bindings::window_from_callback(callback);

    // 8. If targetGlobal or listenerGlobal is a Window object whose associated Document is not fully active, then
    //    continue.
    if (listener_window && !listener_window->associated_document().is_fully_active())
        return;
    // NB: Mostly, targetGlobal is listenerGlobal, which was just checked.
    if (target_global != listener_window) {
        if (auto* target_window = as_if<HTML::Window>(target_global); target_window && !target_window->associated_document().is_fully_active())
            return;
    }

    // 9. Let currentEvent be undefined.
    Event* current_event = nullptr;

    // NB: Each world has a current event of its own, see Window::m_current_event_of_other_worlds.
    GC::Ptr<Bindings::WrapperWorld> listener_world;

    // 10. If listenerGlobal is a Window object:
    if (listener_window) {
        listener_world = Bindings::wrapper_world_from_callback(callback);

        // 1. Set currentEvent to listenerGlobal's current event.
        current_event = listener_window->current_event(*listener_world);

        // 2. If invocationTargetInShadowTree is false, then set listenerGlobal's current event to event.
        if (!invocation_target_in_shadow_tree)
            listener_window->set_current_event(*listener_world, &event);
    }

    // 11. If listener’s passive is true, then set event’s in passive listener flag.
    if (listener.passive() == true)
        event.set_in_passive_listener(true);

    // FIXME: 12. If listenerGlobal is a Window object, then record timing info for event listener given event and listener.

    // 13. Call a user object’s operation with listener’s callback, "handleEvent", « event », and event’s currentTarget attribute value.
    // If this throws an exception, then:
    //     1. Report exception for listener’s callback’s corresponding JavaScript object’s associated realm’s global object.
    // NB: The Rust bindings do these steps, and answer whether the callback threw.
    if (web_dom_invoke_event_listener(callback, event)) {
        // 2. Set legacyOutputDidListenersThrowFlag if given. (Only used by IndexedDB currently)
        legacy_output_did_listeners_throw = true;
    }

    // 14. Unset event’s in passive listener flag.
    event.set_in_passive_listener(false);

    // 15. If listenerGlobal is a Window object, then set listenerGlobal's current event to currentEvent.
    if (listener_window)
        listener_window->set_current_event(*listener_world, current_event);
}

// The callbacks of the dispatch in libweb_rust, see Rust/src/dom/dispatch.rs.
struct RustEventHooks {
    static void run_listener(Event* event, DOMEventListener* listener, bool invocation_target_in_shadow_tree, bool* legacy_output_did_listeners_throw)
    {
        DOM::run_listener(*event, *listener, invocation_target_in_shadow_tree, *legacy_output_did_listeners_throw);
    }

    static bool listener_is_of_world_of_event(Event* event, DOMEventListener* listener)
    {
        auto* error_event = event->rust_event_owner(Bindings::InterfaceName::ErrorEvent);
        auto* promise_rejection_event = error_event ? nullptr : event->rust_event_owner(Bindings::InterfaceName::PromiseRejectionEvent);
        return web_dom_listener_is_of_world_of_event(listener->callback->callback(), error_event, promise_rejection_event);
    }

    static void event_listener_list_changed(EventTarget* target, DOMEventListener* listener, bool added)
    {
        target->run_event_listener_list_changed_steps(*listener, added);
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
};

static constexpr RustFFI::EventHooks s_rust_event_hooks {
    .run_listener = RustEventHooks::run_listener,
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
    // https://w3c.github.io/largest-contentful-paint/#sec-modifications-DOM
    // If target's relevant global object is a Window object, event's type is scroll and its isTrusted is true, set
    // target's relevant global object's has dispatched scroll event to true.
    if (event.is_trusted() && event.type() == HTML::EventNames::scroll) {
        if (auto* window = EventTiming::relevant_window_of_event_target(*target))
            window->set_has_dispatched_scroll_event();
    }

    // https://w3c.github.io/event-timing/#sec-modifications-DOM
    // OPTIMIZATION: Only trusted events of some types are timed, so nothing else needs to look up the window.
    GC::Ptr<EventTiming::PerformanceEventTiming> timing_entry;
    GC::Ptr<HTML::Window> timing_window;
    if (EventTiming::is_considered_for_event_timing(event)) {
        timing_window = EventTiming::relevant_window_of_event_target(*target);
        if (timing_window) {
            // 1. Let interactionId be the result of computing interactionId given event.
            auto interaction_id = EventTiming::compute_interaction_id(event, *timing_window);

            // 2. Let timingEntry be the result of initializing event timing given event, the current high resolution
            //    time, and interactionId.
            timing_entry = EventTiming::initialize_event_timing(event, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*timing_window)), interaction_id);
        }
    }

    // 2. Let targetOverride be target, if legacy target override flag is not given, and target's associated Document
    //    otherwise. [HTML]
    // NOTE: legacy target override flag is only used by HTML and only when target is a Window object.
    GC::Ref<EventTarget> target_override = legacy_target_override ? GC::Ref<EventTarget> { as<HTML::Window>(*target).associated_document() } : target;

    // NB: The dispatch in libweb_rust tells which targets may have listeners for the event by the bit of its type in
    //     their listener type summaries, and by that of its legacy type, as a trusted event's listeners of that type
    //     run where none of its own type do. While those run, it names the event by its legacy type, and by the raw
    //     identity of its type again after, which stays valid as every type with a legacy type is one of the
    //     EventNames, which live as long as the process.
    u16 type_bits = event_type_summary_bit(event.type());
    Optional<Utf16FlyString> legacy_event_type;
    if (event.is_trusted()) {
        legacy_event_type = legacy_event_type_for_event_type(event.type());
        if (legacy_event_type.has_value())
            type_bits |= event_type_summary_bit(*legacy_event_type);
    }

    u8 flags = 0;
    // 4. Let isActivationEvent be true, if event is a MouseEvent object and event's type attribute is "click";
    //    otherwise false.
    bool is_mouse_event = event.is_mouse_event();
    if (is_mouse_event && event.type() == HTML::EventNames::click)
        flags |= RustFFI::DISPATCH_IS_ACTIVATION_EVENT;
    if (event.type() == HTML::EventNames::load)
        flags |= RustFFI::DISPATCH_TYPE_IS_LOAD;
    if (event.is_trusted() && is_mouse_event
        && (event.type() == UIEvents::EventNames::mousedown || event.type() == UIEvents::EventNames::mouseup
            || event.type() == UIEvents::EventNames::click || event.type() == UIEvents::EventNames::dblclick))
        flags |= RustFFI::DISPATCH_PATH_ENDS_BELOW_DISABLED_FORM_CONTROL;
    if (event.is_trusted() && event.is_pointer_event())
        flags |= RustFFI::DISPATCH_IS_TRUSTED_POINTER_EVENT;

    auto const* last_target = RustFFI::rust_dom_dispatch(&event, target.ptr(), target_override.ptr(), event.touch_target_list().span(), type_bits, event.type().raw_identity(), legacy_event_type.has_value() ? legacy_event_type->raw_identity() : 0, flags, &legacy_output_did_listeners_throw);

    // https://w3c.github.io/event-timing/#sec-modifications-DOM
    // 1. Finalize event timing passing timingEntry, event, target, and the current high resolution time as inputs.
    if (timing_entry)
        EventTiming::finalize_event_timing(timing_entry, event, const_cast<EventTarget&>(*last_target), HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*timing_window)));

    // 13. Return false if event's canceled flag is set; otherwise true.
    return !event.cancelled();
}

// The "get the parent" of target given event, which is not being dispatched, as it would be if origin were the
// invocation target of the first item of event's path.
// https://dom.spec.whatwg.org/#get-the-parent
EventTarget* get_the_parent(EventTarget& target, Event const& event, EventTarget& origin)
{
    return const_cast<EventTarget*>(RustFFI::rust_dom_get_the_parent(&event, &target, &origin, event.type() == HTML::EventNames::load));
}

}
