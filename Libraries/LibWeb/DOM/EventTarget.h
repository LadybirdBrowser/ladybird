/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::DOM {

// See DOM/Node.h.
struct RustMadePrefix;

// The bit of an event type in the listener type summaries of an event target's core (see Rust/src/dom/event_target.rs):
// one of 16, picked from the type's interned identity, which is the same for every equal type.
inline u16 event_type_summary_bit(Utf16FlyString const& type)
{
    return static_cast<u16>(1u << ((static_cast<u64>(type.raw_identity()) * 0x9E3779B97F4A7C15ull) >> 60));
}

class WEB_API EventTarget : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(EventTarget, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(EventTarget);

public:
    virtual ~EventTarget() override = default;

    static GC::Ref<EventTarget> create();

    virtual bool is_focusable() const { return false; }

    struct EventListenerOptions {
        bool capture { false };
    };

    struct AddEventListenerOptions {
        bool capture { false };
        Optional<bool> passive;
        bool once { false };
        GC::Ptr<AbortSignal> signal;
    };

    void add_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, AddEventListenerOptions const& options);
    void remove_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, EventListenerOptions const& options);

    virtual bool dispatch_event(Event&);

    virtual EventTarget* get_parent(Event const&) { return nullptr; }

    void add_an_event_listener(DOMEventListener&);
    void append_event_listener(DOMEventListener&);
    void remove_an_event_listener(DOMEventListener&);
    void erase_all_event_listeners_and_handlers();

    // The steps that follow from adding listener to the event listener list, if added, or from removing it, which
    // libweb_rust runs only where there are any (see Rust/src/dom/event_listeners.rs).
    void run_event_listener_list_changed_steps(DOMEventListener const& listener, bool added);

    virtual bool has_activation_behavior() const;
    virtual void activation_behavior(Event const&);

    bool has_event_listener(Utf16FlyString const& type) const;
    // Whether the target has a listener of the type whose removed is false and whose passive is not true.
    bool has_non_passive_event_listener(Utf16FlyString const& type) const;
    Vector<Utf16FlyString> event_types_of_event_listeners() const;
    // https://dom.spec.whatwg.org/#eventtarget-event-listener-list
    size_t event_listener_count() const;
    DOMEventListener& event_listener_at(size_t index) const;
    bool has_blocking_wheel_event_listener() const;
    bool has_blocking_keyboard_event_listener() const;
    bool has_event_listeners() const { return (m_event_target_core.capture_listener_types | m_event_target_core.bubble_listener_types) != 0; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
    // NB: For an attribute without a namespace. libweb_rust runs the steps for the event handler content attributes of
    //     GlobalEventHandlers, see Rust/src/dom/event_handlers.rs.
    void element_event_handler_attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& value);

    // Whether the target may have a listener of any of the types whose bits are set in types, see
    // event_type_summary_bit(). A type whose bit is clear has none.
    bool may_have_event_listener(u16 types) const { return ((m_event_target_core.capture_listener_types | m_event_target_core.bubble_listener_types) & types) != 0; }

protected:
    EventTarget();
    explicit EventTarget(RustMadePrefix);

    // Says what the target's class is, which its constructor does. See the EVENT_TARGET_* flags.
    void set_event_target_core_flag(u8 flag) { m_event_target_core.flags |= flag; }

    // NB: A class that overrides this sets EVENT_TARGET_HAS_EVENT_LISTENER_LIST_CHANGED_STEPS, without which libweb_rust
    //     does not run it.
    virtual void event_listener_list_changed() { }

    virtual void visit_edges(Cell::Visitor&) override;
    virtual size_t external_memory_size() const override;

private:
    void add_abort_steps(DOMEventListener&);

    template<typename>
    friend struct GC::CellConstructionHook;

    // NB: The core comes first, right after all of the base class (see the static_asserts in EventTarget()). It is in a
    //     union, so that EventTarget(RustMadePrefix) can leave it as libweb_rust made it.
    union {
        RustFFI::EventTargetCore m_event_target_core;
    };

    // NB: The target's data, which libweb_rust allocates as the target first needs it, and frees as the target is
    //     destroyed: the event listener list, https://dom.spec.whatwg.org/#eventtarget-event-listener-list, and the
    //     event handler maps, https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-map (see
    //     Rust/src/dom/event_listeners.rs and Rust/src/dom/event_handlers.rs).
    // NB: GC cells destroy nothing in a destructor body of their own, so the member frees the data in its destructor.
    class DataPointer {
        AK_MAKE_NONCOPYABLE(DataPointer);
        AK_MAKE_NONMOVABLE(DataPointer);

    public:
        DataPointer() = default;
        ~DataPointer();

        RustFFI::EventTargetData* ptr() const { return m_pointer; }

    private:
        RustFFI::EventTargetData* m_pointer { nullptr };
    };
    DataPointer m_data;
};

}

namespace GC {

// Tells libweb_rust, as an event target that is no node is constructed, whether its class has a "get the parent" of its
// own (see Rust/src/dom/event_target.rs). DOM::Node says what a node's class has in a hook of its own.
template<typename T>
requires(IsBaseOf<Web::DOM::EventTarget, T> && !IsBaseOf<Web::DOM::Node, T>)
struct CellConstructionHook<T> {
    static void did_construct(T& target)
    {
        using Web::DOM::Event;
        using Web::DOM::EventTarget;
        // NB: The dispatch in libweb_rust asks only nodes whether they have activation behavior.
        static_assert(IsSame<decltype(&T::has_activation_behavior), bool (EventTarget::*)() const>);
        if constexpr (!IsSame<decltype(&T::get_parent), EventTarget* (EventTarget::*)(Event const&)>)
            target.set_event_target_core_flag(Web::DOM::RustFFI::EVENT_TARGET_HAS_GET_THE_PARENT);
    }
};

}
