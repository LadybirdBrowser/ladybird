/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/CompressedPointer.h>
#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/ExecutionContext.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/Shape.h>

namespace JS {

using namespace EmbeddingABI;

static JSExecutionContext const* execution_context_to_abi(ExecutionContext const& execution_context)
{
    return reinterpret_cast<JSExecutionContext const*>(&execution_context);
}

static NonnullOwnPtr<ExecutionContext> adopt_execution_context_from_abi(JSExecutionContext* execution_context)
{
    VERIFY(execution_context);
    return adopt_own(*reinterpret_cast<ExecutionContext*>(execution_context));
}

NonnullOwnPtr<ExecutionContext> ExecutionContext::create(u32 registers_and_locals_count, ReadonlySpan<Value> constants, u32 arguments_count)
{
    return adopt_execution_context_from_abi(js_execution_context_create(registers_and_locals_count, constants.size(), arguments_count));
}

void ExecutionContext::operator delete(void* execution_context)
{
    js_execution_context_destroy(static_cast<JSExecutionContext*>(execution_context));
}

GC::Ptr<Realm> ExecutionContext::realm_of_function() const
{
    // NB: An ECMAScript function runs in the realm of its shape.
    if (function->is_ecmascript_function_object())
        return &function->shape().realm();
    return cell_from_abi<Realm>(js_execution_context_realm(execution_context_to_abi(*this)));
}

}
