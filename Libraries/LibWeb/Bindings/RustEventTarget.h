/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/UIEvents/UIEvent.h>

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
    virtual RustInterfaceCell* rust_interface_owner(InterfaceName&) override;
    virtual void visit_edges(Visitor&) override;

    InterfaceName m_owner_interface_name { InterfaceName::Unknown };
    GC::Ptr<RustInterfaceCell> m_owner;
    GetTheParent m_get_the_parent { nullptr };
    EventListenerListChanged m_event_listener_list_changed { nullptr };
};

// NB: The Rust bindings write the owner of an event as they create it, at the offsets that RustEventTarget.cpp gives
//     them in web_bindings_rust_event_owner_layout.
class RustEventOwner {
public:
    RustInterfaceCell* get(InterfaceName) const;
    RustInterfaceCell* cell() const { return m_cell.ptr(); }
    RustInterfaceCell* owner(InterfaceName&) const;
    void visit_edges(GC::Cell::Visitor&);

    static constexpr size_t interface_name_offset();
    static constexpr size_t cell_offset();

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

    static constexpr size_t owner_offset();

    // For the init*Event() operations of its owner.
    using DOM::Event::initialize_event;

private:
    RustEvent(Utf16FlyString const& type, DOM::EventInit const&, HighResolutionTime::DOMHighResTimeStamp);

    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual RustInterfaceCell* rust_interface_owner(InterfaceName&) override;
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

    // The kind of the event, which tells the events of the interfaces that inherit from MouseEvent and PointerEvent
    // apart as cheaply as their classes did when they were implemented in C++.
    enum class Kind : u8 {
        UIEvent,
        MouseEvent,
        PointerEvent,
    };

    static GC::Ref<RustUIEvent> create(Utf16FlyString const& type, UIEvents::UIEventInit const&, HighResolutionTime::DOMHighResTimeStamp, Kind = Kind::UIEvent);

    RustInterfaceCell* owner() const { return m_owner.cell(); }

    static constexpr size_t owner_offset();
    static constexpr size_t which_offset();

    // For the init*Event() operations of its owner.
    using DOM::Event::initialize_event;
    void set_view(GC::Ptr<HTML::WindowProxy> view) { m_view = view; }
    void set_detail(int detail) { m_detail = detail; }

private:
    RustUIEvent(Utf16FlyString const& type, UIEvents::UIEventInit const&, HighResolutionTime::DOMHighResTimeStamp, Kind);

    virtual u32 which() const override;
    virtual bool is_mouse_event() const override { return m_kind != Kind::UIEvent; }
    virtual bool is_pointer_event() const override { return m_kind == Kind::PointerEvent; }
    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual RustInterfaceCell* rust_interface_owner(InterfaceName&) override;
    virtual void visit_edges(Visitor&) override;
    virtual RustInterfaceCell* rust_event_owner(InterfaceName) const override;

    // NB: The kind comes first, so that it takes the tail padding of UIEvent.
    Kind m_kind { Kind::UIEvent };
    RustEventOwner m_owner;
    Which m_which { nullptr };
};

}
