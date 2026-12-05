/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/CellAllocator.h>
#include <LibGC/Function.h>
#include <LibJS/Heap/Cell.h>
#include <LibWeb/Forward.h>

namespace Web::WebIDL {

enum class OperationReturnsPromise : u8 {
    Yes,
    No,
};

// https://webidl.spec.whatwg.org/#idl-callback-interface
class CallbackType final : public JS::Cell {
    GC_CELL(CallbackType, JS::Cell);
    GC_DECLARE_ALLOCATOR(CallbackType);

public:
    CallbackType(JS::Object& callback, HTML::EnvironmentSettingsObject& callback_context, OperationReturnsPromise = OperationReturnsPromise::No);
    CallbackType(JS::Object& callback, JS::Realm& callback_context, OperationReturnsPromise = OperationReturnsPromise::No);

    JS::Realm& associated_realm() const;

    GC::NonnullMember<JS::Object> callback;

    // https://webidl.spec.whatwg.org/#dfn-callback-context
    GC::NonnullMember<HTML::EnvironmentSettingsObject> callback_context;

    // Non-standard property used to distinguish Promise-returning callbacks in callback-related AOs
    // NB: Kept in the embedder flags of the cell, so that the two members above fill the cell after its header.
    OperationReturnsPromise operation_returns_promise() const { return static_cast<OperationReturnsPromise>(embedder_flags()); }

private:
    virtual void visit_edges(Cell::Visitor&) override;
};

// NB: A callback for the event listeners and the observers that LibWeb creates for itself, whose object is a built-in
//     function in the realm of the settings object, which is its callback context. The Rust bindings create it, see
//     Bindings/Rust/src/webidl/callback_type.rs. When called, the function runs the steps with the event that its first
//     argument is the wrapper of, or with null if it is not one.
using NativeCallbackSteps = GC::Function<void(DOM::Event*)>;
WEB_API GC::Ref<CallbackType> create_native_callback(HTML::EnvironmentSettingsObject&, GC::Ref<NativeCallbackSteps>);

}
