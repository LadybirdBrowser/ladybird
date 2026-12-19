/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-event-listener
// NOTE: The spec calls this "event listener", and it's *importantly* not the same as "EventListener"
class DOMEventListener : public GC::Cell {
    GC_CELL(DOMEventListener, GC::Cell);
    GC_DECLARE_ALLOCATOR(DOMEventListener);

public:
    DOMEventListener();
    ~DOMEventListener();

    // NB: The boolean fields of the listener are flags of the cell, see the EVENT_LISTENER_* flags in
    //     Rust/src/dom/event_listeners.rs, which reads the listener in place.

    // capture (a boolean, initially false)
    bool capture() const { return has_flag(RustFFI::EVENT_LISTENER_CAPTURE); }
    void set_capture(bool value) { set_flag(RustFFI::EVENT_LISTENER_CAPTURE, value); }

    // A listener created by C++ keeps the callback cell it was given. Callers may hold weak references
    // to that cell. Listeners added from script keep the callback data below instead.
    GC::Member<WebIDL::CallbackType> callback;

    // signal (null or an AbortSignal object)
    GC::Member<DOM::AbortSignal> signal;

    // type (a string)
    Utf16FlyString type;

    // NB: Together these have the layout of CallbackTypeData in the bindings.
    GC::Member<HTML::EnvironmentSettingsObject> inline_callback_context;
    GC::Member<GC::ForeignCell> inline_callback_object;

    // passive (null or a boolean, initially null)
    Optional<bool> passive() const
    {
        if (!has_flag(RustFFI::EVENT_LISTENER_PASSIVE_IS_SET))
            return {};
        return has_flag(RustFFI::EVENT_LISTENER_PASSIVE);
    }
    void set_passive(Optional<bool> value)
    {
        set_flag(RustFFI::EVENT_LISTENER_PASSIVE_IS_SET, value.has_value());
        set_flag(RustFFI::EVENT_LISTENER_PASSIVE, value.value_or(false));
    }

    // once (a boolean, initially false)
    bool once() const { return has_flag(RustFFI::EVENT_LISTENER_ONCE); }
    void set_once(bool value) { set_flag(RustFFI::EVENT_LISTENER_ONCE, value); }

    // removed (a boolean for bookkeeping purposes, initially false)
    bool removed() const { return has_flag(RustFFI::EVENT_LISTENER_REMOVED); }

private:
    virtual void visit_edges(Cell::Visitor&) override;

    bool has_flag(u8 flag) const { return embedder_flags() & flag; }
    void set_flag(u8 flag, bool value) { set_embedder_flags(static_cast<u8>(value ? (embedder_flags() | flag) : (embedder_flags() & ~flag))); }
};

}
