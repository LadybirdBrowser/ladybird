/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/Bindings/EventTarget.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Gamepad/EventNames.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/UIEvents/KeyCode.h>

namespace Web::Bindings {

// Defined in Libraries/LibWeb/Bindings/Rust/src/bindings/callback.rs.
extern "C" HTML::Window* web_bindings_callback_associated_window(WebIDL::CallbackType&);
extern "C" WrapperWorld* web_bindings_callback_associated_wrapper_world(WebIDL::CallbackType&);

HTML::Window* window_from_callback(WebIDL::CallbackType& callback)
{
    return web_bindings_callback_associated_window(callback);
}

WrapperWorld& wrapper_world_from_callback(WebIDL::CallbackType& callback)
{
    return *web_bindings_callback_associated_wrapper_world(callback);
}

}

namespace Web::DOM {

extern "C" {

// Called by Bindings/Rust/src/dom/event_handler_processing.rs and Bindings/Rust/src/dom/event_handlers.rs.
WebIDL::CallbackType* web_dom_event_handler_callback_for_event(Event&, WebIDL::CallbackType&, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload);
bool web_dom_uncompiled_event_handler(EventTarget&, EventTarget** element, EventTarget** document, EventTarget** form_owner, HTML::EnvironmentSettingsObject** settings_object);
}

GC_DEFINE_ALLOCATOR(EventTarget);

EventTarget::EventTarget()
    : m_event_target_core {}
{
    // NB: The bindings tell an event target from any other wrappable by this flag, or by the class id of a node, see
    //     Rust/src/dom/event_target.rs. The nodes libweb_rust makes construct their event target without it.
    set_embedder_flags(embedder_flags() | RustFFI::WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE);

    // NB: libweb_rust reads an event target as the EventTargetPrefix it starts with, and finds the target's event
    //     listener list at the start of the data the prefix points to.
    static_assert(sizeof(EventTarget) == sizeof(RustFFI::EventTargetPrefix));
    static_assert(offsetof(EventTarget, m_event_target_core) == offsetof(RustFFI::EventTargetPrefix, core));
    static_assert(offsetof(EventTarget, m_data) == offsetof(RustFFI::EventTargetPrefix, data));
    static_assert(sizeof(DataPointer) == sizeof(RustFFI::EventTargetData*));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(EventTarget, m_event_target_core) >= sizeof(Bindings::GCAllocatedWrappable));
}

EventTarget::EventTarget(RustMadePrefix)
    : GCAllocatedWrappable(EmbedderTypeIdIsWritten {})
{
}

EventTarget::DataPointer::~DataPointer()
{
    RustFFI::rust_dom_event_target_data_destroy(m_pointer);
}

// https://dom.spec.whatwg.org/#dom-eventtarget-eventtarget
GC::Ref<EventTarget> EventTarget::create()
{
    // The new EventTarget() constructor steps are to do nothing.
    return GC::Heap::the().allocate<EventTarget>();
}

void EventTarget::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    // NB: libweb_rust traces the fields it defines of a target that is no node, and its data, see Rust/src/dom/trace.rs.
    //     Every node is an object libweb_rust defines, which traces them before it calls this.
    RustFFI::rust_dom_trace_event_target(this, reinterpret_cast<GCVisitor*>(&visitor));
}

size_t EventTarget::external_memory_size() const
{
    return JS::saturating_add_external_memory_size(Base::external_memory_size(), RustFFI::rust_dom_event_target_data_external_memory_size(m_data.ptr()));
}

static void invalidate_compositor_keyboard_scroll_state(EventTarget& target, DOMEventListener const& listener)
{
    if (!AK::first_is_one_of(listener.type, u"keydown"sv, u"keypress"sv))
        return;
    if (auto* window = as_if<HTML::Window>(target))
        window->associated_document().page().keyboard_scroll_event_path_changed(target);
    else if (auto* node = as_if<Node>(target))
        node->document().page().keyboard_scroll_event_path_changed(target);
}

static bool is_blocking_wheel_event_listener(DOMEventListener const& listener)
{
    return AK::first_is_one_of(listener.type, u"wheel"sv, u"mousewheel"sv) && listener.passive() != true;
}

static void invalidate_compositor_wheel_event_listener_state(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_blocking_wheel_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        auto& document = window->associated_document();
        document.set_needs_to_record_display_list();
        document.page().invalidate_compositor_wheel_event_listener_state(document);
        return;
    }

    if (auto* node = as_if<Node>(event_target)) {
        // The document remembers that a blocking listener lives in it, so that a node arriving
        // under this one later derives the state it inherits.
        node->document().set_may_have_blocking_wheel_event_listener();
        node->update_inside_blocking_wheel_event_handler_state_for_subtree();
        node->set_needs_repaint();
        node->document().page().invalidate_compositor_wheel_event_listener_state(node->document());
    }
}

static bool is_css_animation_event_listener(DOMEventListener const& listener)
{
    return AK::first_is_one_of(listener.type,
        HTML::EventNames::animationcancel,
        HTML::EventNames::animationend,
        HTML::EventNames::animationiteration,
        HTML::EventNames::animationstart,
        HTML::EventNames::webkitAnimationEnd,
        HTML::EventNames::webkitAnimationIteration,
        HTML::EventNames::webkitAnimationStart);
}

static void wake_animation_frame_pump_for_animation_event_listener(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_css_animation_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        if (Core::StatsLog::the())
            set_rendering_pending(window->associated_document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
        window->associated_document().page().client().request_frame();
        return;
    }

    if (auto* node = as_if<Node>(event_target)) {
        set_rendering_pending(node->document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
        node->document().page().client().request_frame();
    }
}

static void prepare_to_observe_css_animation_events(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_css_animation_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        window->associated_document().prepare_to_observe_css_animation_events();
        return;
    }

    if (auto* node = as_if<Node>(event_target))
        node->document().prepare_to_observe_css_animation_events();
}

static void update_needs_beforeunload_check(EventTarget& event_target, DOMEventListener const& listener)
{
    if (listener.type != HTML::EventNames::beforeunload)
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;

    auto navigable = window->associated_document().navigable();
    if (!navigable)
        return;

    navigable->page().update_needs_beforeunload_check();
}

// A storage event made in another process reaches this one only through the mirror of the map it changed, and a
// window that has never touched its storage has no mirror. So the moment a window starts listening for storage
// events, its Storage objects are created, which connects the mirrors and brings the events.
static void connect_storage_for_storage_event_listener(EventTarget& event_target, DOMEventListener const& listener)
{
    if (listener.type != HTML::EventNames::storage)
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;
    auto document = window->associated_document_if_any();
    if (!document || !document->is_fully_active())
        return;

    if (auto local_storage = window->local_storage(); !local_storage.is_error())
        local_storage.value()->connect();
    if (auto session_storage = window->session_storage(); !session_storage.is_error())
        session_storage.value()->connect();
}

static void notify_page_that_window_listens_for_gamepad_events(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!first_is_one_of(listener.type, Gamepad::EventNames::gamepadconnected, Gamepad::EventNames::gamepaddisconnected))
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;

    auto& document = window->associated_document();
    if (!document.navigable())
        return;

    if (!document.is_allowed_to_use_feature(PolicyControlledFeature::Gamepad))
        return;

    window->page().client().page_did_start_using_gamepads();
}

// https://dom.spec.whatwg.org/#dom-eventtarget-addeventlistener
void EventTarget::add_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, AddEventListenerOptions const& options)
{
    // 1. Let capture, passive, once, and signal be the result of flattening more options.

    // 2. Add an event listener with this and an event listener whose type is type, callback is callback, capture is capture, passive is passive,
    //    once is once, and signal is signal.

    auto event_listener = GC::Heap::the().allocate<DOMEventListener>();
    event_listener->type = type;
    event_listener->callback = callback;
    event_listener->signal = options.signal;
    event_listener->set_capture(options.capture);
    event_listener->set_passive(options.passive);
    event_listener->set_once(options.once);
    add_an_event_listener(*event_listener);
}

// https://dom.spec.whatwg.org/#add-an-event-listener
void EventTarget::add_an_event_listener(DOMEventListener& listener)
{
    // FIXME: 1. If eventTarget is a ServiceWorkerGlobalScope object, its service worker’s script resource’s has ever been evaluated flag is set,
    //           and listener’s type matches the type attribute value of any of the service worker events, then report a warning to the console
    //           that this might not give the expected results. [SERVICE-WORKERS]

    // 2. If listener’s signal is not null and is aborted, then return.
    if (listener.signal && listener.signal->aborted())
        return;

    // NB: libweb_rust runs steps 3 to 5, see Rust/src/dom/event_listeners.rs, and the steps that follow from appending
    //     the listener, see run_event_listener_list_changed_steps().
    if (!RustFFI::rust_dom_add_an_event_listener(this, &listener))
        return;

    add_abort_steps(listener);
}

// Steps 5 and 6 of https://dom.spec.whatwg.org/#add-an-event-listener, for the bindings, which ran steps 2 to 4 and
// found that step 5 appends the listener.
void EventTarget::append_event_listener(DOMEventListener& listener)
{
    // NB: libweb_rust appends the listener, and runs the steps that follow from that, see
    //     run_event_listener_list_changed_steps().
    RustFFI::rust_dom_append_event_listener(this, &listener);

    add_abort_steps(listener);
}

// Step 6 of https://dom.spec.whatwg.org/#add-an-event-listener
void EventTarget::add_abort_steps(DOMEventListener& listener)
{
    // 6. If listener’s signal is not null, then add the following abort steps to it:
    if (listener.signal) {
        // NOTE: `this` and `listener` are protected by AbortSignal using GC::HeapFunction.
        (void)listener.signal->add_abort_algorithm(GC::create_function(GC::Heap::the(), GC::captures(*this, listener), [](EventTarget& self, DOMEventListener& listener) {
            // 1. Remove an event listener with eventTarget and listener.
            self.remove_an_event_listener(listener);
        }));
    }
}

// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
void EventTarget::remove_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, EventListenerOptions const& options)
{
    // 1. Let capture be the result of flattening options.
    bool capture = options.capture;

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture is capture,
    //    then remove an event listener with this and that event listener.
    // NB: libweb_rust looks for the listener and removes it, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_matching_event_listener(this, type.raw_identity(), callback.ptr(), capture);
}

// https://dom.spec.whatwg.org/#remove-an-event-listener
void EventTarget::remove_an_event_listener(DOMEventListener& listener)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_an_event_listener(this, &listener);
}

void EventTarget::run_event_listener_list_changed_steps(DOMEventListener const& listener, bool added)
{
    if (added)
        prepare_to_observe_css_animation_events(*this, listener);
    invalidate_compositor_keyboard_scroll_state(*this, listener);
    invalidate_compositor_wheel_event_listener_state(*this, listener);
    if (added)
        wake_animation_frame_pump_for_animation_event_listener(*this, listener);
    update_needs_beforeunload_check(*this, listener);
    event_listener_list_changed();
    if (added) {
        notify_page_that_window_listens_for_gamepad_events(*this, listener);
        connect_storage_for_storage_event_listener(*this, listener);
    }
}

// Steps 3.1, 3.2, 3.5 and 3.6 of https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler,
// for the Rust bindings, which compile the event handler of event_target whose value is an internal raw uncompiled
// handler, in Libraries/LibWeb/Bindings/Rust/src/dom/event_handlers.rs: writes element (null if there is none),
// document, form owner (null if there is none) and settings object, and returns false if scripting is disabled for
// document.
bool web_dom_uncompiled_event_handler(EventTarget& event_target, EventTarget** element_out, EventTarget** document_out, EventTarget** form_owner_out, HTML::EnvironmentSettingsObject** settings_object_out)
{
    // 1. If eventTarget is an element, then let element be eventTarget, and document be element's node document.
    //    Otherwise, eventTarget is a Window object, let element be null, and document be eventTarget's associated Document.
    GC::Ptr<Element> element;
    GC::Ptr<Document> document;

    if (auto* element_event_target = as_if<Element>(event_target)) {
        element = element_event_target;
        document = &element_event_target->document();
    } else {
        auto& window_event_target = as<HTML::Window>(event_target);
        document = window_event_target.associated_document();
    }

    VERIFY(document);

    // 2. If scripting is disabled for document, then return null.
    if (document->is_scripting_disabled())
        return false;

    // 5. If element is not null and element has a form owner, let form owner be that form owner. Otherwise, let form owner be null.
    GC::Ptr<HTML::HTMLFormElement> form_owner;
    if (auto* form_associated_element = as_if<HTML::FormAssociatedElement>(element.ptr())) {
        if (auto* form = form_associated_element->form())
            form_owner = form;
    }

    // 6. Let settings object be the relevant settings object of document.
    *settings_object_out = &document->relevant_settings_object();

    *element_out = element.ptr();
    *document_out = document.ptr();
    *form_owner_out = form_owner.ptr();
    return true;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#erase-all-event-listeners-and-handlers
void EventTarget::erase_all_event_listeners_and_handlers()
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_handlers.rs.
    RustFFI::rust_dom_erase_all_event_listeners_and_handlers(this);
}

// Steps 4 and 5 of https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm, given
// callback, for the Rust bindings, which ran steps 2 and 3, in
// Libraries/LibWeb/Bindings/Rust/src/dom/event_handler_processing.rs.
WebIDL::CallbackType* web_dom_event_handler_callback_for_event(Event& event, WebIDL::CallbackType& callback, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload)
{
    auto& event_target = *event.current_target();
    auto const& name = event.type();

    // 4. If callback's associated realm's global object is a Window object whose associated Document is not fully
    //    active, then return.
    if (auto* window = Bindings::window_from_callback(callback); window && !window->associated_document().is_fully_active())
        return nullptr;

    // 5. Let special error event handling be true if event is an ErrorEvent object, event's type is error, and event's currentTarget implements the WindowOrWorkerGlobalScope mixin.
    //    Otherwise, let special error event handling be false.
    if (name == HTML::EventNames::error && is<HTML::WindowOrWorkerGlobalScopeMixin>(event_target))
        *special_error_event = event.rust_event_owner(Bindings::InterfaceName::ErrorEvent);

    // NB: Step 7 processes the return value of a BeforeUnloadEvent of type beforeunload.
    *is_beforeunload = name == HTML::EventNames::beforeunload;
    *before_unload_event = event.rust_event_owner(Bindings::InterfaceName::BeforeUnloadEvent);

    return &callback;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
void EventTarget::element_event_handler_attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& value)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_handlers.rs.
    RustFFI::rust_dom_element_event_handler_attribute_changed(&as<Node>(*this), local_name.raw_identity(), value.has_value() ? value->raw_identity() : 0, value.has_value());
}

bool EventTarget::dispatch_event(Event& event)
{
    // https://html.spec.whatwg.org/multipage/interaction.html#activation-triggering-input-event
    auto is_activation_triggering_input_event = [&]() -> bool {
        // An activation triggering input event is any event whose isTrusted attribute is true and whose type is one of:
        if (!event.is_trusted())
            return false;

        // keydown, provided the key is neither the Esc key nor a shortcut key reserved by the user agent.
        if (event.type() == UIEvents::EventNames::keydown)
            return UIEvents::keyboard_event_key_code(event) != static_cast<u32>(UIEvents::KeyCode::Key_Escape);

        // mousedown.
        if (event.type() == UIEvents::EventNames::mousedown)
            return true;

        // pointerdown, provided the event's pointerType is "mouse".
        if (event.type() == UIEvents::EventNames::pointerdown) {
            if (auto pointer_type = UIEvents::pointer_event_pointer_type(event); pointer_type.has_value())
                return *pointer_type == u"mouse"sv;
        }

        // pointerup, provided the event's pointerType is not "mouse".
        if (event.type() == UIEvents::EventNames::pointerup) {
            if (auto pointer_type = UIEvents::pointer_event_pointer_type(event); pointer_type.has_value())
                return *pointer_type != u"mouse"sv;
        }

        // touchend.
        if (event.type() == UIEvents::EventNames::touchend)
            return true;

        return false;
    };

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
    // When a user interaction causes firing of an activation triggering input event in a Document document,
    // the user agent must perform the following activation notification steps before dispatching the event:
    if (is_activation_triggering_input_event()) {
        GC::Ptr<Document> document = [&]() -> GC::Ptr<Document> {
            if (auto* window = as_if<HTML::Window>(*this))
                return window->associated_document();
            if (auto* node = as_if<Node>(*this))
                return node->document();
            return nullptr;
        }();

        if (document)
            HTML::Window::run_activation_notification_steps(*document);
    }

    return EventDispatcher::dispatch(*this, event);
}

bool EventTarget::has_event_listener(Utf16FlyString const& type) const
{
    if (!may_have_event_listener(event_type_summary_bit(type)))
        return false;
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::OfType, type.raw_identity());
}

bool EventTarget::has_non_passive_event_listener(Utf16FlyString const& type) const
{
    if (!may_have_event_listener(event_type_summary_bit(type)))
        return false;
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::NonPassiveOfType, type.raw_identity());
}

Vector<Utf16FlyString> EventTarget::event_types_of_event_listeners() const
{
    Vector<Utf16FlyString> types;
    auto count = event_listener_count();
    for (size_t index = 0; index < count; ++index) {
        auto const& type = event_listener_at(index).type;
        if (!types.contains_slow(type))
            types.append(type);
    }
    return types;
}

size_t EventTarget::event_listener_count() const
{
    return RustFFI::rust_dom_event_listener_count(this);
}

DOMEventListener& EventTarget::event_listener_at(size_t index) const
{
    return *RustFFI::rust_dom_event_listener_at(this, index);
}

bool EventTarget::has_blocking_wheel_event_listener() const
{
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::BlockingWheel, 0);
}

bool EventTarget::has_blocking_keyboard_event_listener() const
{
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::BlockingKeyboard, 0);
}

bool EventTarget::has_activation_behavior() const
{
    return false;
}

void EventTarget::activation_behavior(Event const&)
{
}

}

namespace Web::DOM {

extern "C" {

// Called by the Rust bindings of EventTarget, see Bindings/Rust/src/dom/event_target.rs.
WEB_API EventTarget* web_dom_event_target_create_for_constructor();

EventTarget* web_dom_event_target_create_for_constructor()
{
    return EventTarget::create().ptr();
}
}

}
