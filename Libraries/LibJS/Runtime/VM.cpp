/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2022, David Tuin <davidot@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/Environment.h>
#include <LibJS/Runtime/ExecutionContext.h>
#include <LibJS/Runtime/JobCallback.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Script.h>
#include <LibJS/ScriptAndModuleABIConversions.h>

namespace JS {

using namespace EmbeddingABI;

static_assert(to_underlying(Promise::RejectionOperation::Reject) == JS_PROMISE_REJECTION_OPERATION_REJECT);
static_assert(to_underlying(Promise::RejectionOperation::Handle) == JS_PROMISE_REJECTION_OPERATION_HANDLE);

static_assert(sizeof(Value) == sizeof(JSValue));

#if defined(AK_OS_WINDOWS)
static thread_local VM* s_the = nullptr;

VM& VM::the()
{
    return *s_the;
}

bool VM::exists_on_this_thread()
{
    return s_the != nullptr;
}
#else
constinit thread_local VM* VM::s_the = nullptr;
#endif

static JSVM* vm_abi(VM const& vm)
{
    return vm_to_abi(const_cast<VM&>(vm));
}

static JSExecutionContext* execution_context_to_abi(ExecutionContext& execution_context)
{
    return reinterpret_cast<JSExecutionContext*>(&execution_context);
}

static Realm* realm_from_abi(JSRealm* realm)
{
    return cell_from_abi<Realm>(realm);
}

static ReadonlySpan<Value> values_from_abi(JSValue const* values, size_t count)
{
    if (count == 0)
        return {};
    return { reinterpret_cast<Value const*>(values), count };
}

// The runtime calls the VM's host hooks through these, each with the facade's VM as its data.
struct HostHookThunks {
    static VM& vm_of(void* data)
    {
        return *static_cast<VM*>(data);
    }

    static void promise_rejection_tracker(void* data, JSVM*, JSObject* promise, u8 operation)
    {
        vm_of(data).host_promise_rejection_tracker(cell_ref_from_abi<Promise>(promise), static_cast<Promise::RejectionOperation>(operation));
    }

    static JSCompletion call_job_callback(void* data, JSVM*, JSJobCallback* job_callback, JSValue this_value, JSValue const* arguments, size_t argument_count)
    {
        return completion_to_abi(vm_of(data).host_call_job_callback(cell_ref_from_abi<JobCallback>(job_callback), value_from_abi(this_value), values_from_abi(arguments, argument_count)));
    }

    static void enqueue_promise_job(void* data, JSVM*, JSPromiseJob* job, JSRealm* realm)
    {
        VERIFY(job);
        vm_of(data).host_enqueue_promise_job(PromiseJob { *reinterpret_cast<GC::Cell*>(job) }, realm ? realm_from_abi(realm) : nullptr);
    }

    static bool promise_job_queue_is_empty(void* data, JSVM*)
    {
        return vm_of(data).host_promise_job_queue_is_empty();
    }

    static JSJobCallback* make_job_callback(void* data, JSVM*, JSObject* callable)
    {
        return cell_to_abi<JSJobCallback>(*vm_of(data).host_make_job_callback(cell_ref_from_abi<FunctionObject>(callable)));
    }
};

// The hooks that VM has no member for keep the runtime's own behavior.
static constexpr JSVmHostHooks s_host_hook_thunks {
    .ensure_can_add_private_element = nullptr,
    .ensure_can_compile_strings = nullptr,
    .get_code_for_eval = nullptr,
    .promise_rejection_tracker = HostHookThunks::promise_rejection_tracker,
    .call_job_callback = HostHookThunks::call_job_callback,
    .enqueue_finalization_registry_cleanup_job = nullptr,
    .enqueue_promise_job = HostHookThunks::enqueue_promise_job,
    .promise_job_queue_is_empty = HostHookThunks::promise_job_queue_is_empty,
    .make_job_callback = HostHookThunks::make_job_callback,
    .get_import_meta_properties = nullptr,
    .finalize_import_meta = nullptr,
    .get_supported_import_attributes = nullptr,
    .load_imported_module = nullptr,
    .unrecognized_date_string = nullptr,
    .resize_array_buffer = nullptr,
    .grow_shared_array_buffer = nullptr,
    .system_utc_epoch_nanoseconds = nullptr,
    .on_unimplemented_property_access = nullptr,
};

NonnullRefPtr<VM> VM::create()
{
    // NOTE: We only allow a single VM instance per thread.
    //       However, test runners need to create and destroy VMs repeatedly,
    //       so we allow recreating the VM as long as the previous one was destroyed.
    VERIFY(!s_the);

    return adopt_ref(*new VM);
}

VM::VM()
{
    VERIFY(static_cast<void*>(m_engine_storage) == static_cast<void*>(this));

    // The embedder's C++ cells live in the VM's heap.
    JSVmOptions options {
        .become_thread_default_heap = true,
    };
    VERIFY(js_vm_construct_at(m_engine_storage, sizeof(m_engine_storage), alignof(VM), &options));

    m_heap = reinterpret_cast<GC::Heap*>(js_vm_heap(vm_abi(*this)));
    s_the = this;

    install_default_host_hooks();
    js_vm_set_embedder(vm_abi(*this), &s_host_hook_thunks, this);
}

VM::~VM()
{
    VERIFY(s_the == this);

    // The hooks may hold roots, which have to go before the heap does, and the data of the embedder's agent may not
    // outlive the VM.
    js_vm_set_agent(vm_abi(*this), nullptr);
    js_vm_set_embedder(vm_abi(*this), nullptr, nullptr);
    clear_host_hooks();

    js_vm_destroy_at(vm_abi(*this));

    s_the = nullptr;
}

void VM::unref() const
{
    VERIFY(m_reference_count > 0);
    if (--m_reference_count == 0)
        delete const_cast<VM*>(this);
}

// NB: An embedder whose Rust code owns the VM of its thread creates it with js_embedder_create_vm(), which hands out a
//     reference to it, and gives that reference up with js_embedder_release_vm() on the same thread.
extern "C" {
JS_API void js_embedder_create_vm();
JS_API void js_embedder_release_vm();
}

void js_embedder_create_vm()
{
    auto vm = VM::create();
    vm->ref();
}

void js_embedder_release_vm()
{
    VM::the().unref();
}

void VM::install_default_host_hooks()
{
    // The runtime tracks no rejections for an embedder by itself.
    host_promise_rejection_tracker = [](Promise&, Promise::RejectionOperation) {
    };

    host_call_job_callback = [this](JobCallback& job_callback, Value this_value, ReadonlySpan<Value> arguments) -> ThrowCompletionOr<Value> {
        return completion_from_abi<Value>(js_vm_default_host_call_job_callback(vm_abi(*this), cell_to_abi<JSJobCallback>(job_callback), value_to_abi(this_value), reinterpret_cast<JSValue const*>(arguments.data()), arguments.size()));
    };

    host_enqueue_promise_job = [this](PromiseJob job, GC::Ptr<Realm> realm) {
        js_vm_default_host_enqueue_promise_job(vm_abi(*this), reinterpret_cast<JSPromiseJob*>(job.m_job.ptr()), realm ? realm_to_abi(*realm) : nullptr);
    };

    host_promise_job_queue_is_empty = [this] {
        return js_vm_default_host_promise_job_queue_is_empty(vm_abi(*this));
    };

    host_make_job_callback = [this](FunctionObject& function_object) {
        return JobCallback::create(*this, function_object, nullptr);
    };
}

void VM::clear_host_hooks()
{
    host_promise_rejection_tracker = nullptr;
    host_call_job_callback = nullptr;
    host_enqueue_promise_job = nullptr;
    host_make_job_callback = nullptr;
    host_promise_job_queue_is_empty = nullptr;
}

ThrowCompletionOr<Value> VM::run(Script& script, GC::Ptr<Environment> lexical_environment_override)
{
    auto* abi_lexical_environment_override = lexical_environment_override ? cell_to_abi<JSEnvironment>(*lexical_environment_override) : nullptr;
    return completion_from_abi<Value>(js_script_run(vm_abi(*this), cell_to_abi<JSScript>(script), abi_lexical_environment_override));
}

void VM::request_interrupt()
{
    js_vm_request_interrupt(vm_abi(*this));
}

bool VM::interrupt_requested() const
{
    return js_vm_interrupt_requested(vm_abi(*this));
}

bool VM::is_waiting_on_shared_memory() const
{
    return js_vm_is_waiting_on_shared_memory(vm_abi(*this));
}

void VM::push_execution_context_growing_the_stack(ExecutionContext& execution_context)
{
    js_execution_context_push(vm_abi(*this), execution_context_to_abi(execution_context));
}

}
