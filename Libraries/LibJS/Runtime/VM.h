/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2022, David Tuin <davidot@serenityos.org>
 * Copyright (c) 2023, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibGC/Heap.h>
#include <LibJS/Embedding/Layout.h>
#include <LibJS/Export.h>
#include <LibJS/Heap/Cell.h>
#include <LibJS/Heap/EngineCell.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/ExecutionContext.h>
#include <LibJS/Runtime/Promise.h>
#include <LibJS/Runtime/PromiseJob.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/Value.h>

namespace JS {

struct HostHookThunks;

// The VM of the Rust runtime, which this object holds in its first bytes, so that a VM& of C++ and the runtime's VM
// pointer are the same address: the runtime passes it to raw native functions as their VM&. The host hooks are
// C++ members after it, and the runtime calls them through one table of thunks.
class JS_API VM {
    AK_MAKE_NONCOPYABLE(VM);
    AK_MAKE_NONMOVABLE(VM);

    // The runtime's VM is constructed here, and must stay at the start of the object.
    alignas(JS_LAYOUT_VM_ALIGN) u8 m_engine_storage[JS_LAYOUT_VM_SIZE];

public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<VM> create();
    ~VM();

    // VM is reference counted like an AK::RefCounted, whose count would have to come first.
    void ref() const { ++m_reference_count; }
    void unref() const;

    // The VM of the calling thread. A thread that runs a VM creates and destroys it, and has at most one at a time.
#if defined(AK_OS_WINDOWS)
    static VM& the();
    static bool exists_on_this_thread();
#else
    ALWAYS_INLINE static VM& the() { return *s_the; }
    ALWAYS_INLINE static bool exists_on_this_thread() { return s_the != nullptr; }
#endif

    // A thread that runs a VM should have a stack of at least this size, which is what main threads usually get. The
    // default for other threads can be far less (512 KiB on macOS), where recursion that works on the main thread would
    // end in a RangeError.
    static constexpr size_t MINIMUM_THREAD_STACK_SIZE = 8 * MiB;

    GC::Heap& heap() const { return *m_heap; }

    ThrowCompletionOr<Value> run(Script&, GC::Ptr<Environment> lexical_environment_override = nullptr);

    // Stops script on this VM for good: it unwinds past every handler, finally blocks included, up to the native code
    // that ran it, and nothing runs on this VM anymore. Native code sees a thrown exception, and whatever it tries to
    // run next throws one as well. Any thread may call this, as long as the VM stays alive until it returns.
    void request_interrupt();
    [[nodiscard]] bool interrupt_requested() const;

    // Whether the thread of this VM sleeps in Atomics.wait() or memory.atomic.wait, on the list that a notify takes it
    // off. Any thread may call this, as long as the VM stays alive until it returns.
    [[nodiscard]] bool is_waiting_on_shared_memory() const;

    // Pushes onto the runtime's execution context stack in place, as the runtime itself does, unless the stack's
    // storage is full, which only the runtime can grow.
    void push_execution_context(ExecutionContext& execution_context)
    {
        auto length = execution_context_stack_length();
        if (length == execution_context_stack_capacity()) [[unlikely]] {
            push_execution_context_growing_the_stack(execution_context);
            return;
        }
        execution_context.caller_frame = nullptr;
        execution_context.caller_return_pc = 0;
        execution_context.caller_dst_raw = 0;
        execution_context.caller_is_construct = false;
        execution_context.caller_is_derived_construct = false;
        auto& entry = execution_context_stack_entries()[length];
        entry.execution_context = &execution_context;
        entry.previous_running_execution_context = running_execution_context_or_null();
        entry.previous_realm = engine_head_field<Realm*>(JS_LAYOUT_VM_CURRENT_REALM_OFFSET);
        set_engine_head_field<size_t>(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_LENGTH_OFFSET, length + 1);
        set_engine_head_field<ExecutionContext*>(JS_LAYOUT_VM_RUNNING_EXECUTION_CONTEXT_OFFSET, &execution_context);
        set_engine_head_field<Realm*>(JS_LAYOUT_VM_CURRENT_REALM_OFFSET, execution_context.realm().ptr());
    }

    ExecutionContext* pop_execution_context()
    {
        auto length = execution_context_stack_length();
        VERIFY(length > 0);
        auto const& entry = execution_context_stack_entries()[length - 1];
        set_engine_head_field<size_t>(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_LENGTH_OFFSET, length - 1);
        set_engine_head_field<ExecutionContext*>(JS_LAYOUT_VM_RUNNING_EXECUTION_CONTEXT_OFFSET, entry.previous_running_execution_context);
        set_engine_head_field<Realm*>(JS_LAYOUT_VM_CURRENT_REALM_OFFSET, entry.previous_realm.ptr());
        return entry.execution_context;
    }

    // https://tc39.es/ecma262/#running-execution-context
    // At any point in time, there is at most one execution context per agent that is actually executing code.
    // This is known as the agent's running execution context.
    ExecutionContext const& running_execution_context() const
    {
        auto const* execution_context = running_execution_context_or_null();
        VERIFY(execution_context);
        return *execution_context;
    }

    size_t argument_count() const { return running_execution_context().argument_count; }
    Value argument(size_t index) const { return running_execution_context().argument(index); }

    // The host hooks, which start out with the runtime's own behavior.

    Function<void(Promise&, Promise::RejectionOperation)> host_promise_rejection_tracker;
    Function<ThrowCompletionOr<Value>(JobCallback&, Value, ReadonlySpan<Value>)> host_call_job_callback;
    Function<void(PromiseJob, GC::Ptr<Realm>)> host_enqueue_promise_job;
    Function<GC::Ref<JobCallback>(FunctionObject&)> host_make_job_callback;
    Function<bool()> host_promise_job_queue_is_empty;

private:
    friend struct HostHookThunks;

    VM();

    void install_default_host_hooks();
    void clear_host_hooks();

    template<typename Field>
    Field engine_head_field(size_t offset) const
    {
        Field field;
        __builtin_memcpy(&field, m_engine_storage + offset, sizeof(field));
        return field;
    }

    template<typename Field>
    void set_engine_head_field(size_t offset, Field field)
    {
        __builtin_memcpy(m_engine_storage + offset, &field, sizeof(field));
    }

    ExecutionContext* running_execution_context_or_null() const
    {
        static_assert(JS_LAYOUT_VM_RUNNING_EXECUTION_CONTEXT_SIZE == sizeof(ExecutionContext*));
        return engine_head_field<ExecutionContext*>(JS_LAYOUT_VM_RUNNING_EXECUTION_CONTEXT_OFFSET);
    }

    size_t execution_context_stack_length() const
    {
        static_assert(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_LENGTH_SIZE == sizeof(size_t));
        return engine_head_field<size_t>(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_LENGTH_OFFSET);
    }

    size_t execution_context_stack_capacity() const
    {
        static_assert(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_CAPACITY_SIZE == sizeof(size_t));
        return engine_head_field<size_t>(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_CAPACITY_OFFSET);
    }

    // An entry of the runtime's execution context stack: a context pushed onto it, and the context that was running
    // when it was pushed, with the current realm of then, which the pop of the entry makes current again.
    struct ExecutionContextStackEntry {
        ExecutionContext* execution_context;
        ExecutionContext* previous_running_execution_context;
        GC::Ptr<Realm> previous_realm;
    };
    static_assert(sizeof(ExecutionContextStackEntry) == JS_LAYOUT_EXECUTION_CONTEXT_STACK_ENTRY_SIZE);
    static_assert(__builtin_offsetof(ExecutionContextStackEntry, execution_context) == JS_LAYOUT_EXECUTION_CONTEXT_STACK_ENTRY_EXECUTION_CONTEXT_OFFSET);
    static_assert(__builtin_offsetof(ExecutionContextStackEntry, previous_running_execution_context) == JS_LAYOUT_EXECUTION_CONTEXT_STACK_ENTRY_PREVIOUS_RUNNING_EXECUTION_CONTEXT_OFFSET);
    static_assert(__builtin_offsetof(ExecutionContextStackEntry, previous_realm) == JS_LAYOUT_EXECUTION_CONTEXT_STACK_ENTRY_PREVIOUS_REALM_OFFSET);

    ExecutionContextStackEntry* execution_context_stack_entries() const
    {
        static_assert(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_ENTRIES_SIZE == sizeof(ExecutionContextStackEntry*));
        return engine_head_field<ExecutionContextStackEntry*>(JS_LAYOUT_VM_EXECUTION_CONTEXT_STACK_ENTRIES_OFFSET);
    }

    void push_execution_context_growing_the_stack(ExecutionContext&);

#if !defined(AK_OS_WINDOWS)
    // NB: Cell::vm() reads this all the time, so it stays inline where it can: a DLL cannot export a thread_local.
    AK_TLS_INITIAL_EXEC static constinit thread_local VM* s_the;
#endif

    mutable u32 m_reference_count { 1 };
    GC::Heap* m_heap { nullptr };
};

template<typename GlobalObjectType, typename... Args>
[[nodiscard]] static NonnullOwnPtr<ExecutionContext> create_simple_execution_context(VM& vm, [[maybe_unused]] Args&&... args)
{
    static_assert(IsSame<GlobalObjectType, GlobalObject> && sizeof...(Args) == 0, "The runtime creates the ordinary global object; a host global object comes from a callback of Realm::initialize_host_defined_realm()");
    return MUST(Realm::initialize_host_defined_realm(vm, nullptr, nullptr));
}

ALWAYS_INLINE VM& Cell::vm() const { return VM::the(); }
ALWAYS_INLINE VM& EngineCell::vm() const { return VM::the(); }

}
