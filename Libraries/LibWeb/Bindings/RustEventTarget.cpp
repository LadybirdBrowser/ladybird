/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Utils.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(RustEventTarget);
GC_DEFINE_ALLOCATOR(RustEvent);
GC_DEFINE_ALLOCATOR(RustUIEvent);

GC::Ref<RustEventTarget> RustEventTarget::create()
{
    return GC::Heap::the().allocate<RustEventTarget>();
}

void RustEventTarget::set_owner(InterfaceName interface_name, RustInterfaceCell& owner, GetTheParent get_the_parent)
{
    VERIFY(!m_owner);
    m_owner_interface_name = interface_name;
    m_owner = owner;
    m_get_the_parent = get_the_parent;
}

DOM::EventTarget* RustEventTarget::get_parent(DOM::Event const&)
{
    VERIFY(m_owner);
    return m_get_the_parent(m_owner.ptr());
}

void RustEventTarget::event_listener_list_changed()
{
    if (m_event_listener_list_changed)
        m_event_listener_list_changed(m_owner.ptr());
}

RustInterfaceCell* RustEventTarget::rust_interface_owner(InterfaceName& interface_name)
{
    VERIFY(m_owner);
    interface_name = m_owner_interface_name;
    return m_owner.ptr();
}

void RustEventTarget::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_owner);
}

GC::Ref<RustEvent> RustEvent::create(Utf16FlyString const& type, DOM::EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<RustEvent>(type, event_init, time_stamp);
}

RustEvent::RustEvent(Utf16FlyString const& type, DOM::EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : DOM::Event(type, event_init, time_stamp)
{
}

RustInterfaceCell* RustEventOwner::get(InterfaceName interface_name) const
{
    return m_interface_name == interface_name ? m_cell.ptr() : nullptr;
}

RustInterfaceCell* RustEventOwner::owner(InterfaceName& interface_name) const
{
    VERIFY(m_cell);
    interface_name = m_interface_name;
    return m_cell.ptr();
}

void RustEventOwner::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_cell);
}

RustInterfaceCell* RustEvent::rust_interface_owner(InterfaceName& interface_name)
{
    return m_owner.owner(interface_name);
}

void RustEvent::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_owner.visit_edges(visitor);
}

RustInterfaceCell* RustEvent::rust_event_owner(InterfaceName interface_name) const
{
    return m_owner.get(interface_name);
}

GC::Ref<RustUIEvent> RustUIEvent::create(Utf16FlyString const& type, UIEvents::UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp, Kind kind)
{
    return GC::Heap::the().allocate<RustUIEvent>(type, event_init, time_stamp, kind);
}

RustUIEvent::RustUIEvent(Utf16FlyString const& type, UIEvents::UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp, Kind kind)
    : UIEvent(type, event_init, time_stamp)
    , m_kind(kind)
{
}

u32 RustUIEvent::which() const
{
    if (!m_which)
        return Base::which();
    return m_which(m_owner.cell());
}

RustInterfaceCell* RustUIEvent::rust_interface_owner(InterfaceName& interface_name)
{
    return m_owner.owner(interface_name);
}

constexpr size_t RustEventOwner::interface_name_offset() { return offsetof(RustEventOwner, m_interface_name); }
constexpr size_t RustEventOwner::cell_offset() { return offsetof(RustEventOwner, m_cell); }
constexpr size_t RustEvent::owner_offset() { return offsetof(RustEvent, m_owner); }
constexpr size_t RustUIEvent::owner_offset() { return offsetof(RustUIEvent, m_owner); }
constexpr size_t RustUIEvent::which_offset() { return offsetof(RustUIEvent, m_which); }

static_assert(sizeof(InterfaceName) == sizeof(u16));
static_assert(sizeof(GC::Ptr<RustInterfaceCell>) == sizeof(void*));
static_assert(sizeof(RustUIEvent::Which) == sizeof(void*));

void RustUIEvent::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_owner.visit_edges(visitor);
}

RustInterfaceCell* RustUIEvent::rust_event_owner(InterfaceName interface_name) const
{
    return m_owner.get(interface_name);
}

}

using namespace Web;
using namespace Web::Bindings;

// Where the owner of a RustEvent and of a RustUIEvent is in the event's cell, which the Rust bindings write as they
// create the event, declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs.
struct RustEventOwnerLayout {
    size_t event_owner;
    size_t ui_event_owner;
    size_t ui_event_which;
    size_t owner_interface_name;
    size_t owner_cell;
};

extern "C" {
extern RustEventOwnerLayout const web_bindings_rust_event_owner_layout;
}

RustEventOwnerLayout const web_bindings_rust_event_owner_layout {
    .event_owner = RustEvent::owner_offset(),
    .ui_event_owner = RustUIEvent::owner_offset(),
    .ui_event_which = RustUIEvent::which_offset(),
    .owner_interface_name = RustEventOwner::interface_name_offset(),
    .owner_cell = RustEventOwner::cell_offset(),
};

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs.
extern "C" {

RustEventTarget* web_bindings_create_event_target();
void web_bindings_set_event_target_owner(RustEventTarget*, u16 interface_name, RustInterfaceCell* owner, RustEventTarget::GetTheParent);
void web_bindings_set_event_listener_list_changed_steps(RustEventTarget*, RustEventTarget::EventListenerListChanged);
bool web_bindings_has_event_listener(DOM::EventTarget*, ReadonlyBytes type);
bool web_bindings_has_event_listeners(DOM::EventTarget*);
void web_bindings_add_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
void web_bindings_remove_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
DOM::Event* web_bindings_create_event(ReadonlyBytes type, bool bubbles, bool cancelable, bool composed, HighResolutionTime::DOMHighResTimeStamp time_stamp);
RustEvent* web_bindings_create_rust_event(FlatPtr type, bool bubbles, bool cancelable, bool composed, HighResolutionTime::DOMHighResTimeStamp time_stamp);
RustUIEvent* web_bindings_create_rust_ui_event(FlatPtr type, bool bubbles, bool cancelable, bool composed, HTML::WindowProxy* view, i32 detail, RustUIEvent::Kind, HighResolutionTime::DOMHighResTimeStamp time_stamp);
RustUIEvent* web_bindings_create_user_input_event(DOM::Node* target, DOM::RustFFI::UserInputEventType, DOM::RustFFI::InputType, size_t* input_type_name, bool* is_input_method_composing, bool is_activation_triggering_input_event);
void web_bindings_ui_event_set_view(RustUIEvent*, HTML::WindowProxy* view);
void web_bindings_ui_event_set_view_and_detail(RustUIEvent*, HTML::WindowProxy* view, i32 detail);
bool web_bindings_dispatch_event(DOM::EventTarget*, DOM::Event*);
bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget*, DOM::Event*);
void web_bindings_initialize_event(RustEvent*, FlatPtr type, bool bubbles, bool cancelable);
DOM::EventTarget* web_bindings_event_retarget_against_current_target(DOM::Event*, DOM::EventTarget* object);
}

RustEventTarget* web_bindings_create_event_target()
{
    return RustEventTarget::create().ptr();
}

void web_bindings_set_event_target_owner(RustEventTarget* event_target, u16 interface_name, RustInterfaceCell* owner, RustEventTarget::GetTheParent get_the_parent)
{
    event_target->set_owner(static_cast<InterfaceName>(interface_name), *owner, get_the_parent);
}

void web_bindings_set_event_listener_list_changed_steps(RustEventTarget* event_target, RustEventTarget::EventListenerListChanged steps)
{
    event_target->set_event_listener_list_changed_steps(steps);
}

bool web_bindings_has_event_listener(DOM::EventTarget* event_target, ReadonlyBytes type)
{
    return event_target->has_event_listener(Utf16FlyString::from_utf8_without_validation(type));
}

bool web_bindings_has_event_listeners(DOM::EventTarget* event_target)
{
    return event_target->has_event_listeners();
}

void web_bindings_add_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->add_event_listener(Utf16FlyString::from_utf8_without_validation(type), DOM::IDLEventListener::create(*callback), {});
}

void web_bindings_remove_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->remove_event_listener(Utf16FlyString::from_utf8_without_validation(type), DOM::IDLEventListener::create(*callback), {});
}

DOM::Event* web_bindings_create_event(ReadonlyBytes type, bool bubbles, bool cancelable, bool composed, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    DOM::EventInit event_init { .bubbles = bubbles, .cancelable = cancelable, .composed = composed };
    return DOM::Event::create(Utf16FlyString::from_utf8_without_validation(type), event_init, time_stamp).ptr();
}

RustEvent* web_bindings_create_rust_event(FlatPtr type, bool bubbles, bool cancelable, bool composed, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    DOM::EventInit event_init { .bubbles = bubbles, .cancelable = cancelable, .composed = composed };
    auto type_string = Utf16String::from_raw(type);
    return RustEvent::create(Utf16FlyString::from_utf16(type_string.utf16_view()), event_init, time_stamp).ptr();
}

RustUIEvent* web_bindings_create_rust_ui_event(FlatPtr type, bool bubbles, bool cancelable, bool composed, HTML::WindowProxy* view, i32 detail, RustUIEvent::Kind kind, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    UIEvents::UIEventInit event_init;
    event_init.bubbles = bubbles;
    event_init.cancelable = cancelable;
    event_init.composed = composed;
    event_init.view = view;
    event_init.detail = detail;
    auto type_string = Utf16String::from_raw(type);
    return RustUIEvent::create(Utf16FlyString::from_utf16(type_string.utf16_view()), event_init, time_stamp, kind).ptr();
}

static Utf16FlyString const& user_input_event_type(DOM::RustFFI::UserInputEventType type)
{
    using Type = DOM::RustFFI::UserInputEventType;
    switch (type) {
    case Type::Keydown:
        return UIEvents::EventNames::keydown;
    case Type::Keypress:
        return UIEvents::EventNames::keypress;
    case Type::Keyup:
        return UIEvents::EventNames::keyup;
    case Type::TextInput:
        return UIEvents::EventNames::textInput;
    case Type::BeforeInput:
        return UIEvents::EventNames::beforeinput;
    case Type::Input:
        return HTML::EventNames::input;
    }
    VERIFY_NOT_REACHED();
}

RustUIEvent* web_bindings_create_user_input_event(DOM::Node* target, DOM::RustFFI::UserInputEventType type, DOM::RustFFI::InputType input_type, size_t* input_type_name, bool* is_input_method_composing, bool is_activation_triggering_input_event)
{
    auto& document = target->document();
    UIEvents::UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = type != DOM::RustFFI::UserInputEventType::Input;
    event_init.composed = true;
    if (type == DOM::RustFFI::UserInputEventType::Input)
        *is_input_method_composing = document.is_input_method_composing();
    if (type == DOM::RustFFI::UserInputEventType::TextInput)
        event_init.view = document.navigable()->active_window_proxy();
    if (type == DOM::RustFFI::UserInputEventType::BeforeInput)
        *input_type_name = UIEvents::InputTypes::input_type_name(input_type).raw_identity();
    auto event = RustUIEvent::create(user_input_event_type(type), event_init, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document)));

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
    // When a user interaction causes firing of an activation triggering input event in a Document document, the user
    // agent must perform the following activation notification steps before dispatching the event:
    if (is_activation_triggering_input_event)
        HTML::Window::run_activation_notification_steps(document);
    return event.ptr();
}

void web_bindings_ui_event_set_view(RustUIEvent* event, HTML::WindowProxy* view)
{
    event->set_view(view);
}

void web_bindings_ui_event_set_view_and_detail(RustUIEvent* event, HTML::WindowProxy* view, i32 detail)
{
    web_bindings_ui_event_set_view(event, view);
    event->set_detail(detail);
}

bool web_bindings_dispatch_event(DOM::EventTarget* target, DOM::Event* event)
{
    return target->dispatch_event(*event);
}

bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget* target, DOM::Event* event)
{
    bool legacy_output_did_listeners_throw_flag = false;
    DOM::EventDispatcher::dispatch(*target, *event, false, legacy_output_did_listeners_throw_flag);
    return legacy_output_did_listeners_throw_flag;
}

void web_bindings_initialize_event(RustEvent* event, FlatPtr type, bool bubbles, bool cancelable)
{
    auto type_string = Utf16String::from_raw(type);
    event->initialize_event(Utf16FlyString::from_utf16(type_string.utf16_view()), bubbles, cancelable);
}

DOM::EventTarget* web_bindings_event_retarget_against_current_target(DOM::Event* event, DOM::EventTarget* object)
{
    return DOM::retarget(object, event->current_target().ptr());
}

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/dom_event_target.rs.
extern "C" {

DOM::EventTarget* web_bindings_window_of_window_proxy(HTML::WindowProxy&);
DOM::EventTarget* web_bindings_window_or_remote_window_of_window_proxy(HTML::WindowProxy&, HTML::RemoteWindow** remote_window);
void web_bindings_append_event_listener(DOM::EventTarget*, size_t type, WebIDL::CallbackType* callback, bool capture, bool passive, bool once, DOM::AbortSignal* signal);
}

DOM::EventTarget* web_bindings_window_of_window_proxy(HTML::WindowProxy& window_proxy)
{
    return window_proxy.window().ptr();
}

DOM::EventTarget* web_bindings_window_or_remote_window_of_window_proxy(HTML::WindowProxy& window_proxy, HTML::RemoteWindow** remote_window)
{
    *remote_window = nullptr;
    if (auto remote = window_proxy.remote_window()) {
        *remote_window = remote.ptr();
        return nullptr;
    }
    return window_proxy.window().ptr();
}

void web_bindings_append_event_listener(DOM::EventTarget* target, size_t type, WebIDL::CallbackType* callback, bool capture, bool passive, bool once, DOM::AbortSignal* signal)
{
    auto listener = GC::Heap::the().allocate<DOM::DOMEventListener>();
    listener->type = Utf16FlyString::from_raw(static_cast<FlatPtr>(type));
    listener->callback = DOM::IDLEventListener::create(*callback);
    listener->signal = signal;
    listener->set_capture(capture);
    listener->set_passive(passive);
    listener->set_once(once);
    target->append_event_listener(*listener);
}
