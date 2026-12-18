/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/EventTarget.h>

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

    // NB: What every owner of one Rust type has in common, which libweb_rust keeps in a static of the type, so that
    //     the target holds one pointer to it rather than a copy of each part. Laid out as EventTargetOwnerSteps in
    //     Bindings/Rust/src/bindings/event_target.rs.
    struct OwnerSteps {
        u16 interface_name;
        GetTheParent get_the_parent;
        EventListenerListChanged event_listener_list_changed;
    };

    static GC::Ref<RustEventTarget> create();

    void set_owner(RustInterfaceCell&, OwnerSteps const&);
    void set_event_listener_list_changed_steps(OwnerSteps const& steps)
    {
        VERIFY(steps.event_listener_list_changed);
        m_owner_steps = &steps;
        set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_HAS_EVENT_LISTENER_LIST_CHANGED_STEPS);
    }

private:
    RustEventTarget() = default;

    virtual EventTarget* get_parent(DOM::Event const&) override;
    virtual void event_listener_list_changed() override;
    virtual bool is_owned_by_rust_interface_object() const override { return true; }
    virtual RustInterfaceCell* rust_interface_owner(InterfaceName&) override;
    virtual void visit_edges(Visitor&) override;

    GC::Ptr<RustInterfaceCell> m_owner;
    OwnerSteps const* m_owner_steps { nullptr };
};

}
