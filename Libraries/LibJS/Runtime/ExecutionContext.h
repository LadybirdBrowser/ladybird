/*
 * Copyright (c) 2020-2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2021, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/BitCast.h>
#include <AK/Checked.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StdLibExtras.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibJS/Embedding/Layout.h>
#include <LibJS/Export.h>
#include <LibJS/Forward.h>
#include <LibJS/Runtime/Value.h>

namespace JS {

// 9.4 Execution Contexts, https://tc39.es/ecma262/#sec-execution-contexts
// The Rust runtime's execution context, field for field. Its value slots follow it directly: the registers and locals,
// the constants, then the arguments. Only the runtime constructs and destroys one, through create() and the VM's
// interpreter stack.
struct JS_API ExecutionContext {
    static NonnullOwnPtr<ExecutionContext> create(u32 registers_and_locals_count, ReadonlySpan<Value> constants, u32 arguments_count);

    ExecutionContext() = delete;
    ExecutionContext(ExecutionContext const&) = delete;
    ExecutionContext& operator=(ExecutionContext const&) = delete;
    ~ExecutionContext() = default;

    void operator delete(void* execution_context);

    GC::Ptr<FunctionObject> function; // [[Function]]
    // The [[Realm]] of a context without a function. A context with a function runs in the function's realm, and
    // this holds an old value: use realm(). The lightweight frame of a native function call keeps the caller's realm
    // here (see the Rust ExecutionContext).
    GC::Ptr<Realm> realm_without_function;
    // The [[ScriptOrModule]] of a context without a function. That of a context with a function comes from the
    // function, and this holds an old value. It is null, a Script Record or a Module Record, in the one word the Rust
    // runtime keeps it in.
    FlatPtr script_or_module_without_function { 0 };
    GC::Ptr<Environment> lexical_environment; // [[LexicalEnvironment]]
    // NB: Only valid in frames that keep their own variable environment (see the Rust ExecutionContext).
    GC::Ptr<Environment> variable_environment_in_frame;
    // NB: Only valid in frames without a function, and frames of code that makes private environments.
    GC::Ptr<PrivateEnvironment> private_environment_in_frame;

    u64 frame_id { 0 };
    u32 program_counter { 0 };

    bool caller_is_construct { false };
    bool frame_initialized { false };
    u8 suspend_kind { 0 }; // libjs_abi::SuspendKind
    bool is_resumed_async_function { false };

    static constexpr u32 no_yield_continuation = NumericLimits<u32>::max();
    u32 yield_continuation { no_yield_continuation };

    Optional<Value> this_value;

    // The bytecode the context runs, a cell of the runtime that only the runtime looks into.
    GC::Ptr<GC::Cell> executable;

    ExecutionContext* caller_frame { nullptr };
    u32 passed_argument_count { 0 };
    u32 caller_return_pc { 0 };
    u32 caller_dst_raw { 0 };
    u32 registers_and_constants_and_locals_and_arguments_count { 0 };
    u32 argument_count { 0 };

    // Non-standard: Set on an inline frame whose caller waits for it in native code (a call made by JIT code) rather
    // than in the interpreter.
    bool returns_to_native_caller { false };

    // Non-standard: Set while JIT code runs the frame.
    bool runs_jit_code { false };

    // Non-standard: Set on an inline frame of a derived constructor whose frame has its this value, together with
    // caller_is_construct.
    bool caller_is_derived_construct { false };

    // Non-standard: Set on an inline frame of an async function until its call returns the function's promise,
    // together with caller_is_construct.
    bool returns_promise_to_caller { false };

    // The [[NewTarget]] of the call, or undefined.
    Value new_target;

    Value const* registers_and_constants_and_locals_and_arguments() const
    {
        return reinterpret_cast<Value const*>(reinterpret_cast<uintptr_t>(this) + sizeof(ExecutionContext));
    }

    Value const* arguments_data() const
    {
        return registers_and_constants_and_locals_and_arguments() + (registers_and_constants_and_locals_and_arguments_count - argument_count);
    }

    Value argument(size_t index) const
    {
        if (index >= argument_count) [[unlikely]]
            return js_undefined();
        return arguments_data()[index];
    }

    // [[Realm]]
    GC::Ptr<Realm> realm() const
    {
        if (!function)
            return realm_without_function;
        return realm_of_function();
    }

private:
    GC::Ptr<Realm> realm_of_function() const;
};

static_assert(IsTriviallyDestructible<ExecutionContext>);
static_assert(sizeof(Optional<Value>) == sizeof(Value));

#define JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(field, layout_name)                                                  \
    static_assert(__builtin_offsetof(ExecutionContext, field) == JS_LAYOUT_EXECUTION_CONTEXT_##layout_name##_OFFSET); \
    static_assert(sizeof(ExecutionContext::field) == JS_LAYOUT_EXECUTION_CONTEXT_##layout_name##_SIZE);
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(function, FUNCTION)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(realm_without_function, REALM_WITHOUT_FUNCTION)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(script_or_module_without_function, SCRIPT_OR_MODULE_WITHOUT_FUNCTION)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(lexical_environment, LEXICAL_ENVIRONMENT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(variable_environment_in_frame, VARIABLE_ENVIRONMENT_IN_FRAME)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(private_environment_in_frame, PRIVATE_ENVIRONMENT_IN_FRAME)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(frame_id, FRAME_ID)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(program_counter, PROGRAM_COUNTER)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(yield_continuation, YIELD_CONTINUATION)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(caller_is_construct, CALLER_IS_CONSTRUCT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(frame_initialized, FRAME_INITIALIZED)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(suspend_kind, SUSPEND_KIND)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(is_resumed_async_function, IS_RESUMED_ASYNC_FUNCTION)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(this_value, THIS_VALUE)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(executable, EXECUTABLE)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(caller_frame, CALLER_FRAME)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(passed_argument_count, PASSED_ARGUMENT_COUNT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(caller_return_pc, CALLER_RETURN_PC)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(caller_dst_raw, CALLER_DST_RAW)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(registers_and_constants_and_locals_and_arguments_count, REGISTERS_AND_CONSTANTS_AND_LOCALS_AND_ARGUMENTS_COUNT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(argument_count, ARGUMENT_COUNT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(returns_to_native_caller, RETURNS_TO_NATIVE_CALLER)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(runs_jit_code, RUNS_JIT_CODE)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(caller_is_derived_construct, CALLER_IS_DERIVED_CONSTRUCT)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(returns_promise_to_caller, RETURNS_PROMISE_TO_CALLER)
JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT(new_target, NEW_TARGET)
#undef JS_ASSERT_EXECUTION_CONTEXT_FIELD_LAYOUT
static_assert(sizeof(ExecutionContext) == JS_LAYOUT_EXECUTION_CONTEXT_SIZE);
static_assert(alignof(ExecutionContext) == JS_LAYOUT_EXECUTION_CONTEXT_ALIGN);

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<JS::ExecutionContext> = true;
