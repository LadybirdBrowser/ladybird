/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/UIEvents/MouseEvent.h>

namespace Web::Bindings {

// The EventTarget that an object of an interface implemented in Rust owns, whose wrappers are the object's
// (Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs).
class RustEventTarget final : public DOM::EventTarget {
    WEB_NON_IDL_WRAPPABLE(RustEventTarget, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(RustEventTarget);

public:
    // https://dom.spec.whatwg.org/#get-the-parent
    using GetTheParent = RustEventTarget* (*)(RustInterfaceCell * owner);
    using EventListenerListChanged = void (*)(RustInterfaceCell* owner);

    static GC::Ref<RustEventTarget> create();

    void set_owner(InterfaceName, RustInterfaceCell&, GetTheParent);
    void set_event_listener_list_changed_steps(EventListenerListChanged steps)
    {
        m_event_listener_list_changed = steps;
        set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_HAS_EVENT_LISTENER_LIST_CHANGED_STEPS);
    }

private:
    RustEventTarget() = default;

    virtual EventTarget* get_parent(DOM::Event const&) override;
    virtual void event_listener_list_changed() override;
    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual GC::Ref<JS::HostObject> create_wrapper(JS::Realm&) override;
    virtual void visit_edges(Visitor&) override;

    InterfaceName m_owner_interface_name { InterfaceName::Unknown };
    GC::Ptr<RustInterfaceCell> m_owner;
    GetTheParent m_get_the_parent { nullptr };
    EventListenerListChanged m_event_listener_list_changed { nullptr };
};

class RustEventOwner {
public:
    void set(InterfaceName, RustInterfaceCell&);
    RustInterfaceCell* get(InterfaceName) const;
    RustInterfaceCell* cell() const { return m_cell.ptr(); }
    GC::Ref<JS::HostObject> create_wrapper(JS::Realm&) const;
    void visit_edges(GC::Cell::Visitor&);

private:
    InterfaceName m_interface_name { InterfaceName::Unknown };
    GC::Ptr<RustInterfaceCell> m_cell;
};

// The Event that an object of an interface implemented in Rust owns, whose wrappers are the object's.
class RustEvent final : public DOM::Event {
    WEB_NON_IDL_WRAPPABLE(RustEvent, DOM::Event);
    GC_DECLARE_ALLOCATOR(RustEvent);

public:
    static GC::Ref<RustEvent> create(Utf16FlyString const& type, DOM::EventInit const&, HighResolutionTime::DOMHighResTimeStamp);

    void set_owner(InterfaceName, RustInterfaceCell&);

    // For the init*Event() operations of its owner.
    using DOM::Event::initialize_event;

private:
    RustEvent(Utf16FlyString const& type, DOM::EventInit const&, HighResolutionTime::DOMHighResTimeStamp);

    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual GC::Ref<JS::HostObject> create_wrapper(JS::Realm&) override;
    virtual void visit_edges(Visitor&) override;
    virtual RustInterfaceCell* rust_event_owner(InterfaceName) const override;

    RustEventOwner m_owner;
};

// The UIEvent that an object of an interface implemented in Rust that inherits from UIEvent owns, whose wrappers are the
// object's.
class RustUIEvent final : public UIEvents::UIEvent {
    WEB_NON_IDL_WRAPPABLE(RustUIEvent, UIEvents::UIEvent);
    GC_DECLARE_ALLOCATOR(RustUIEvent);

public:
    // The which attribute of the owner, https://w3c.github.io/uievents/#dom-uievent-which, if it is not the one of
    // UIEvent.
    using Which = u32 (*)(RustInterfaceCell* owner);

    static GC::Ref<RustUIEvent> create(Utf16FlyString const& type, UIEvents::UIEventInit const&, HighResolutionTime::DOMHighResTimeStamp);

    void set_owner(InterfaceName, RustInterfaceCell&, Which);

    // For the init*Event() operations of its owner.
    using DOM::Event::initialize_event;
    void set_view(GC::Ptr<HTML::WindowProxy> view) { m_view = view; }

private:
    RustUIEvent(Utf16FlyString const& type, UIEvents::UIEventInit const&, HighResolutionTime::DOMHighResTimeStamp);

    virtual u32 which() const override;
    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual GC::Ref<JS::HostObject> create_wrapper(JS::Realm&) override;
    virtual void visit_edges(Visitor&) override;
    virtual RustInterfaceCell* rust_event_owner(InterfaceName) const override;

    RustEventOwner m_owner;
    Which m_which { nullptr };
};

class RustMouseEvent final : public UIEvents::MouseEvent {
    WEB_NON_IDL_WRAPPABLE(RustMouseEvent, UIEvents::MouseEvent);
    GC_DECLARE_ALLOCATOR(RustMouseEvent);

public:
    static GC::Ref<RustMouseEvent> create(Utf16FlyString const& type, UIEvents::MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

    void set_owner(InterfaceName, RustInterfaceCell&);

private:
    RustMouseEvent(Utf16FlyString const& type, UIEvents::MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual GC::Ref<JS::HostObject> create_wrapper(JS::Realm&) override;
    virtual void visit_edges(Visitor&) override;
    virtual RustInterfaceCell* rust_event_owner(InterfaceName) const override;

    RustEventOwner m_owner;
};

}
