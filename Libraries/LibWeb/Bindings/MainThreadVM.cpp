/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/FFIHelpers.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibFetch/Fetch/Engine/WholeBodyTransport.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/DeferGC.h>
#include <LibGC/Heap.h>
#include <LibGfx/SystemTheme.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Module.h>
#include <LibJS/Runtime/AbstractOperations.h>
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/Environment.h>
#include <LibJS/Runtime/FinalizationRegistry.h>
#include <LibJS/Runtime/GlobalEnvironment.h>
#include <LibJS/Runtime/ModuleRequest.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/SourceTextModule.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/Bindings/Element.h>
#include <LibWeb/Bindings/HostDefined.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/MutationRecord.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/WindowExposedInterfaces.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/PromiseRejectionEvent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>
#include <LibWeb/HTML/Scripting/Script.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Scripting/WorkerAgent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkletGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/ServiceWorker/Job.h>
#include <LibWeb/ServiceWorker/Registration.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/TrustedTypes/TrustedScript.h>
#include <LibWeb/WebAssembly/WebAssembly.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/KeywordSources.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(WebEngineCustomJobCallbackData);

void WebEngineCustomJobCallbackData::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(incumbent_settings);
    visitor.visit(active_script_realm);
    active_script_or_module.visit_edges(visitor);
}

// The VM of the window agent. A process that hosts only workers has none.
static auto& main_thread_vm_ptr()
{
    static NeverDestroyed<RefPtr<JS::VM>> vm;
    return *vm;
}

static Atomic<bool, AK::MemoryOrder::memory_order_relaxed> s_collect_garbage_on_every_allocation { false };
static Atomic<size_t, AK::MemoryOrder::memory_order_relaxed> s_worker_agent_count { 0 };

static HTML::SimilarOriginWindowAgent*& main_thread_similar_origin_window_agent_ptr()
{
    static HTML::SimilarOriginWindowAgent* agent;
    return agent;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#active-script
HTML::Script* active_script()
{
    // 1. Let record be GetActiveScriptOrModule().
    auto record = JS::VM::the().get_active_script_or_module();

    // 2. If record is null, return null.
    // 3. Return record.[[HostDefined]].
    return record.visit(
        [](GC::Ref<JS::Script>& js_script) -> HTML::Script* {
            return as<HTML::ClassicScript>(HTML::script_from_host_defined(js_script->host_defined()));
        },
        [](GC::Ref<JS::Module>& js_module) -> HTML::Script* {
            return as<HTML::ModuleScript>(HTML::script_from_host_defined(js_module->host_defined()));
        },
        [](Empty) -> HTML::Script* {
            return nullptr;
        });
}

static NonnullOwnPtr<HTML::Agent> create_agent(GC::Heap& heap, HTML::AgentType type)
{
    switch (type) {
    case HTML::AgentType::SimilarOriginWindow: {
        auto agent = HTML::SimilarOriginWindowAgent::create(heap);
        main_thread_similar_origin_window_agent_ptr() = agent.ptr();
        return agent;
    }
    case HTML::AgentType::DedicatedWorker:
    case HTML::AgentType::SharedWorker:
        return HTML::WorkerAgent::create(heap, JS::Agent::CanBlock::Yes);
    case HTML::AgentType::ServiceWorker:
        return HTML::WorkerAgent::create(heap, JS::Agent::CanBlock::No);
    default:
        break;
    }
    VERIFY_NOT_REACHED();
}

HTML::SimilarOriginWindowAgent& main_thread_similar_origin_window_agent()
{
    auto* agent = main_thread_similar_origin_window_agent_ptr();
    VERIFY(agent);
    VERIFY(JS::VM::the().agent() == agent);
    return *agent;
}

void set_collect_garbage_on_every_allocation_in_new_agents(bool enabled)
{
    s_collect_garbage_on_every_allocation = enabled;
}

struct AsyncWaitQueueReference {
    AK_ALLOC_WITH_KMALLOC;
    JS::AsyncWaitQueue const* queue;
    ~AsyncWaitQueueReference() { JS::VM::release_async_wait_queue(queue); }
};

struct AsyncWaitEventLoop {
    AK_ALLOC_WITH_KMALLOC;
    NonnullRefPtr<Core::WeakEventLoopReference> loop;
};

static void install_async_wait_hooks(JS::VM& vm)
{
    auto* event_loop = new AsyncWaitEventLoop { Core::EventLoop::current_weak() };
    JS::AsyncWaitHooks hooks {};
    hooks.data = event_loop;
    hooks.wake = [](void* context, JS::AsyncWaitQueue const* queue) {
        auto reference = make<AsyncWaitQueueReference>(queue);
        auto& weak_loop = static_cast<AsyncWaitEventLoop*>(context)->loop;
        weak_loop->deferred_invoke([reference = move(reference)] {
            JS::VM::dispatch_async_wait_queue(reference->queue);
        });
    };
    hooks.destroy = [](void* context) {
        delete static_cast<AsyncWaitEventLoop*>(context);
    };
    hooks.enqueue_resolution = [](void*, u64 id, JS::Realm& realm) {
        // https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuegenericjob
        // 1. Let global be realm's global object.
        auto& global = realm.global_object();
        // 2. Queue a global task on the JavaScript engine task source given global to perform job().
        HTML::queue_global_task(HTML::Task::Source::JavaScriptEngine, global, GC::create_function(realm.heap(), GC::captures(realm, id), [](auto& realm, auto& id) {
            HTML::TemporaryExecutionContext context { realm };
            realm.vm().resolve_async_wait(id);
        }));
    };
    hooks.schedule_timeout = [](void*, u64 id, JS::Realm& realm, double milliseconds) {
        // https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuetimeoutjob
        // 1. Let global be realm's global object.
        auto& global = realm.global_object();
        // 2. Let timeoutStep be an algorithm step which queues a global task on the JavaScript engine task source
        //    given global to perform job().
        auto timeout_step = GC::create_function(realm.heap(), GC::captures(realm, id), [](auto& realm, auto& id) {
            realm.vm().async_wait_timer_fired(id);
            HTML::queue_global_task(HTML::Task::Source::JavaScriptEngine, realm.global_object(), GC::create_function(realm.heap(), GC::captures(realm, id), [](auto& realm, auto& id) {
                HTML::TemporaryExecutionContext context { realm };
                realm.vm().timeout_async_wait(id);
            }));
        });
        // AD-HOC: The timer interface takes signed 32-bit milliseconds. Round up fractional waits, and split longer
        //         waits into chunks; the runtime checks the deadline before timing out the waiter.
        auto delay = static_cast<i32>(min(ceil(milliseconds), static_cast<double>(NumericLimits<i32>::max())));
        // 3. Run steps after a timeout given global, "JavaScript", milliseconds, and timeoutStep.
        if (auto* worklet = impl_from<HTML::WorkletGlobalScope>(&global))
            return worklet->run_steps_after_a_timeout(delay, timeout_step);
        return HTML::relevant_window_or_worker_global_scope(global).run_steps_after_a_timeout(delay, timeout_step);
    };
    hooks.cancel_timeout = [](void*, JS::Realm& realm, i32 timer) {
        if (auto* worklet = impl_from<HTML::WorkletGlobalScope>(&realm.global_object()))
            worklet->cancel_timeout_steps(timer);
        else
            HTML::relevant_window_or_worker_global_scope(realm.global_object()).cancel_timeout_steps(timer);
    };
    vm.set_async_wait_hooks(hooks);
}

void initialize_agent(HTML::AgentType type)
{
    auto new_vm = JS::VM::create();
    auto& vm = *new_vm;
    if (type == HTML::AgentType::SimilarOriginWindow) {
        VERIFY(!main_thread_vm_ptr());
        main_thread_vm_ptr() = new_vm;
        DOM::register_rust_rooted_node_lists();
    } else {
        ++s_worker_agent_count;
        ladybird_did_start_short_lived_thread();
    }
    vm.set_agent(create_agent(vm.heap(), type));
    if (Core::EventLoop::is_running())
        install_async_wait_hooks(vm);

    vm.heap().set_should_collect_on_every_allocation(s_collect_garbage_on_every_allocation);

    // A window agent has the main thread, whose priority its process sets. Workers run below it, at what a worker
    // process would give its own main thread.
    if (type != HTML::AgentType::SimilarOriginWindow) {
        if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInitiated); result.is_error())
            warnln("Could not set the QoS of an agent's thread: {}", result.error());
    }

    vm.on_unimplemented_property_access = [](auto const& object, auto const& property_key) {
        dbgln("FIXME: Unimplemented IDL interface: '{}.{}'", object.class_name(), property_key.to_utf16_string());
    };

    // NOTE: We intentionally leak the JavaScript VM, unless the agent is shut down.
    //       This avoids doing an exhaustive garbage collection on process exit.
    vm.ref();

    // 8.1.6.1 HostEnsureCanAddPrivateElement(O), https://html.spec.whatwg.org/multipage/webappapis.html#the-hostensurecanaddprivateelement-implementation
    vm.host_ensure_can_add_private_element = [](JS::Object const& object) -> JS::ThrowCompletionOr<void> {
        // 1. If O is a WindowProxy object, or implements Location, then return ThrowCompletion(a new TypeError).
        if (HTML::WindowProxy::from_object(object) || impl_from<HTML::Location>(&object))
            return JS::VM::the().throw_completion<JS::TypeError>(u"Cannot add private elements to window or location object"sv);

        // 2. Return NormalCompletion(unused).
        return {};
    };

    // 8.1.6.2 HostEnsureCanCompileStrings(realm, parameterStrings, bodyString, codeString, compilationType, parameterArgs, bodyArg), https://html.spec.whatwg.org/multipage/webappapis.html#hostensurecancompilestrings(realm,-parameterstrings,-bodystring,-codestring,-compilationtype,-parameterargs,-bodyarg)
    vm.host_ensure_can_compile_strings = [](JS::Realm& realm, ReadonlySpan<Utf16String> parameter_strings, Utf16View body_string, Utf16View code_string, JS::CompilationType compilation_type, ReadonlySpan<JS::Value> parameter_args, JS::Value body_arg) -> JS::ThrowCompletionOr<void> {
        // 1. Perform ? EnsureCSPDoesNotBlockStringCompilation(realm, parameterStrings, bodyString, codeString, compilationType, parameterArgs, bodyArg). [CSP]
        return ContentSecurityPolicy::ensure_csp_does_not_block_string_compilation(realm, parameter_strings, body_string, code_string, compilation_type, parameter_args, body_arg);
    };

    // 8.1.6.3 HostGetCodeForEval(argument), https://html.spec.whatwg.org/multipage/webappapis.html#hostgetcodeforeval(argument)
    vm.host_get_code_for_eval = [](JS::Object const& argument) -> GC::Ptr<JS::PrimitiveString> {
        // 1. If argument is a TrustedScript object, then return argument's data.
        if (auto const* trusted_script = impl_from<TrustedTypes::TrustedScript>(&argument))
            return JS::PrimitiveString::create(argument.vm(), trusted_script->to_string());

        // 2. Otherwise, return no-code.
        return {};
    };

    // 8.1.5.3 HostPromiseRejectionTracker(promise, operation), https://html.spec.whatwg.org/multipage/webappapis.html#the-hostpromiserejectiontracker-implementation
    vm.host_promise_rejection_tracker = [](JS::Promise& promise, JS::Promise::RejectionOperation operation) {
        auto& vm = JS::VM::the();

        // NB: Nothing reports what an aborted script left behind.
        if (vm.interrupt_requested())
            return;

        // 1. Let script be the running script.
        //    The running script is the script in the [[HostDefined]] field in the ScriptOrModule component of the running JavaScript execution context.
        HTML::Script* script { nullptr };
        vm.running_execution_context().script_or_module().visit(
            [&script](GC::Ref<JS::Script>& js_script) {
                script = as<HTML::ClassicScript>(HTML::script_from_host_defined(js_script->host_defined()));
            },
            [&script](GC::Ref<JS::Module>& js_module) {
                script = as<HTML::ModuleScript>(HTML::script_from_host_defined(js_module->host_defined()));
            },
            [](Empty) {
            });

        // 2. If script is a classic script and script's muted errors is true, then return.
        // NOTE: is<T>() returns false if nullptr is passed.
        if (is<HTML::ClassicScript>(script)) {
            auto const& classic_script = static_cast<HTML::ClassicScript const&>(*script);
            if (classic_script.muted_errors() == HTML::ClassicScript::MutedErrors::Yes)
                return;
        }

        // 3. Let settingsObject be the current settings object.
        // 4. If script is not null, then set settings object to script's settings object.
        auto& settings_object = script ? script->settings_object() : HTML::current_settings_object();

        auto track_promise_rejection = [&](auto& global_mixin) {
            // 5. Let global be settingsObject's global object.
            auto& global = global_mixin.this_impl();

            switch (operation) {
            // 6. If operation is "reject",
            case JS::Promise::RejectionOperation::Reject:
                // 1. Append promise to global's about-to-be-notified rejected promises list.
                global_mixin.push_onto_about_to_be_notified_rejected_promises_list(promise);
                HTML::current_event_loop().did_reject_promise_without_handler();
                break;
            // 7. If operation is "handle",
            case JS::Promise::RejectionOperation::Handle: {
                // 1. If global's about-to-be-notified rejected promises list contains promise, then remove promise from that list and return.
                bool removed_about_to_be_notified_rejected_promise = global_mixin.remove_from_about_to_be_notified_rejected_promises_list(promise);
                if (removed_about_to_be_notified_rejected_promise)
                    return;

                // 3. Remove promise from global's outstanding rejected promises weak set.
                bool removed_outstanding_rejected_promise = global_mixin.remove_from_outstanding_rejected_promises_weak_set(&promise);

                // 2. If global's outstanding rejected promises weak set does not contain promise, then return.
                // NOTE: This is done out of order because removed_outstanding_rejected_promise will be false if the promise wasn't in the set or true if it was and got removed.
                if (!removed_outstanding_rejected_promise)
                    return;

                // 4. Queue a global task on the DOM manipulation task source given global to fire an event named rejectionhandled at global, using PromiseRejectionEvent,
                //    with the promise attribute initialized to promise, and the reason attribute initialized to the value of promise's [[PromiseResult]] internal slot.
                auto& global_object = settings_object.global_object();
                auto& realm = settings_object.realm();
                HTML::queue_global_task(HTML::Task::Source::DOMManipulation, global_object, GC::create_function(GC::Heap::the(), GC::captures(global, promise, realm), [](auto& global, auto& promise, auto& realm) {
                    auto promise_rejection_event = HTML::create_promise_rejection_event(realm, HTML::EventNames::rejectionhandled, {}, promise, promise.result());
                    global.dispatch_event(promise_rejection_event);
                }));
                break;
            }
            default:
                VERIFY_NOT_REACHED();
            }
        };

        if (auto* worklet_global_scope = impl_from<HTML::WorkletGlobalScope>(&settings_object.global_object()))
            track_promise_rejection(*worklet_global_scope);
        else
            track_promise_rejection(HTML::relevant_window_or_worker_global_scope(settings_object.global_object()));
    };

    // 8.1.5.4.1 HostCallJobCallback(callback, V, argumentsList), https://html.spec.whatwg.org/multipage/webappapis.html#hostcalljobcallback
    vm.host_call_job_callback = [](JS::JobCallback& callback, JS::Value this_value, ReadonlySpan<JS::Value> arguments_list) {
        auto& callback_host_defined = as<WebEngineCustomJobCallbackData>(*callback.custom_data());

        // 1. Let incumbent settings be callback.[[HostDefined]].[[IncumbentSettings]].
        auto& incumbent_settings = callback_host_defined.incumbent_settings;

        // 2. Let script execution context be callback.[[HostDefined]].[[ActiveScriptContext]].
        OwnPtr<JS::ExecutionContext> script_execution_context;
        if (callback_host_defined.active_script_realm) {
            script_execution_context = JS::ExecutionContext::create(0, ReadonlySpan<JS::Value> {}, 0);
            script_execution_context->function = nullptr;
            script_execution_context->set_realm(callback_host_defined.active_script_realm);
            script_execution_context->set_script_or_module(callback_host_defined.active_script_or_module);
        }

        // 3. Prepare to run a callback with incumbent settings.
        HTML::prepare_to_run_callback(incumbent_settings);

        // 4. If script execution context is not null, then push script execution context onto the JavaScript execution context stack.
        auto& vm = JS::VM::the();
        if (script_execution_context)
            vm.push_execution_context(*script_execution_context);

        // 5. Let result be Call(callback.[[Callback]], V, argumentsList).
        auto result = JS::call(vm, callback.callback(), this_value, arguments_list);

        // 6. If script execution context is not null, then pop script execution context from the JavaScript execution context stack.
        if (script_execution_context) {
            VERIFY(&vm.running_execution_context() == script_execution_context.ptr());
            vm.pop_execution_context();
        }

        // 7. Clean up after running a callback with incumbent settings.
        HTML::clean_up_after_running_callback(incumbent_settings);

        // 8. Return result.
        return result;
    };

    // 8.1.5.4.2 HostEnqueueFinalizationRegistryCleanupJob(finalizationRegistry), https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuefinalizationregistrycleanupjob
    vm.host_enqueue_finalization_registry_cleanup_job = [](JS::FinalizationRegistry& finalization_registry) {
        // 1. Let global be finalizationRegistry.[[Realm]]'s global object.
        auto& global = finalization_registry.realm().global_object();

        // 2. Queue a global task on the JavaScript engine task source given global to perform the following steps:
        HTML::queue_global_task(HTML::Task::Source::JavaScriptEngine, global, GC::create_function(GC::Heap::the(), GC::captures(finalization_registry), [](auto& finalization_registry) {
            // 1. Let entry be finalizationRegistry.[[CleanupCallback]].[[Callback]].[[Realm]]'s environment settings object.
            // AD-HOC: The spec assumes [[Callback]] has a [[Realm]] internal slot, but Proxy and BoundFunction
            //         exotic objects do not. Use GetFunctionRealm to unwrap these exotic objects, falling back to
            //         the FinalizationRegistry's own realm on failure.
            // Spec issue: https://github.com/whatwg/html/issues/12326
            HTML::TemporaryExecutionContext context { finalization_registry.realm() };
            auto& callback = finalization_registry.cleanup_callback().callback();
            auto callback_realm = JS::get_function_realm(callback.vm(), callback);
            auto& realm = callback_realm.is_throw_completion() ? finalization_registry.realm() : *callback_realm.value();
            auto& entry = HTML::principal_realm_settings_object(realm);

            // 2. Prepare to run script with entry.
            HTML::prepare_to_run_script(entry);

            // 3. Let result be the result of performing CleanupFinalizationRegistry(finalizationRegistry).
            auto result = finalization_registry.cleanup();

            // 4. Clean up after running script with entry.
            HTML::clean_up_after_running_script(entry);

            // 5. If result is an abrupt completion, then report the exception given by result.[[Value]] for global.
            if (result.is_error())
                HTML::report_exception(result, finalization_registry.realm());
        }));
    };

    // 8.1.5.4.3 HostEnqueuePromiseJob(job, realm), https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuepromisejob
    vm.host_enqueue_promise_job = [](JS::PromiseJob job, GC::Ptr<JS::Realm> realm) {
        auto& vm = JS::VM::the();

        // IMPLEMENTATION DEFINED: The JS spec says we must take implementation defined steps to make the currently active script or module at the time of HostEnqueuePromiseJob being invoked
        //                         also be the active script or module of the job at the time of its invocation.
        //                         This means taking it here now and passing it through to the lambda.
        auto script_or_module = vm.get_active_script_or_module();

        // 1. If realm is not null, then let job settings be the settings object for realm. Otherwise, let job settings be null.
        GC::Ptr<HTML::EnvironmentSettingsObject> job_settings;
        if (realm)
            job_settings = &HTML::principal_realm_settings_object(*realm);

        // 2. Queue a microtask to perform the following steps:
        // This instance of "queue a microtask" uses the "implied document". The best fit for "implied document" here is "If the task is being queued by or for a script, then return the script's settings object's responsible document."
        // Do note that "implied document" from the spec is handwavy and the spec authors are trying to get rid of it: https://github.com/whatwg/html/issues/4980
        auto* script = active_script();

        HTML::queue_a_microtask(script ? script->settings_object().responsible_document().ptr() : nullptr, GC::create_function(GC::Heap::the(), GC::captures(job_settings, move(job), move(script_or_module)), [](auto& job_settings, auto& job, auto& script_or_module) {
            auto& vm = JS::VM::the();

            // The dummy execution context has to be kept up here to keep it alive for the duration of the function.
            OwnPtr<JS::ExecutionContext> dummy_execution_context;

            if (job_settings) {
                // 1. If job settings is not null, then prepare to run script with job settings.
                HTML::prepare_to_run_script(*job_settings);

                // IMPLEMENTATION DEFINED: Additionally to preparing to run a script, we also prepare to run a callback here. This matches WebIDL's
                //                         invoke_callback() / call_user_object_operation() functions, and prevents a crash in host_make_job_callback()
                //                         when getting the incumbent settings object.
                HTML::prepare_to_run_callback(*job_settings);

                // IMPLEMENTATION DEFINED: Per the previous "implementation defined" comment, we must now make the script or module the active script or module.
                //                         Since the only active execution context currently is the realm execution context of job settings, lets attach it here.
                job_settings->realm_execution_context().set_script_or_module(script_or_module);
            } else {
                // FIXME: We need to setup a dummy execution context in case a JS::NativeFunction is called when processing the job.
                //        This is because JS::NativeFunction::call excepts something to be on the execution context stack to be able to get the caller context to initialize the environment.
                //        Do note that the JS spec gives _no_ guarantee that the execution context stack has something on it if HostEnqueuePromiseJob was called with a null realm: https://tc39.es/ecma262/#job-preparedtoevaluatecode
                dummy_execution_context = JS::ExecutionContext::create(0, ReadonlySpan<JS::Value> {}, 0);
                dummy_execution_context->set_script_or_module(script_or_module);
                vm.push_execution_context(*dummy_execution_context);
            }

            // 2. Let result be job().
            auto result = job.run();

            // 3. If job settings is not null, then clean up after running script with job settings.
            if (job_settings) {
                // IMPLEMENTATION DEFINED: Disassociate the realm execution context from the script or module.
                job_settings->realm_execution_context().set_script_or_module(Empty {});

                // IMPLEMENTATION DEFINED: See comment above, we need to clean up the non-standard prepare_to_run_callback() call.
                HTML::clean_up_after_running_callback(*job_settings);

                HTML::clean_up_after_running_script(*job_settings);
            } else {
                // Pop off the dummy execution context. See the above FIXME block about why this is done.
                vm.pop_execution_context();
            }

            // 4. If result is an abrupt completion, then report the exception given by result.[[Value]].
            if (result.is_error())
                HTML::report_exception(result, job_settings->realm());
        }));
    };

    vm.host_promise_job_queue_is_empty = []() -> bool {
        return HTML::current_event_loop().microtask_queue_empty();
    };

    // 8.1.5.4.4 HostMakeJobCallback(callable), https://html.spec.whatwg.org/multipage/webappapis.html#hostmakejobcallback
    vm.host_make_job_callback = [](JS::FunctionObject& callable) -> GC::Ref<JS::JobCallback> {
        // 1. Let incumbent settings be the incumbent settings object.
        auto& incumbent_settings = HTML::incumbent_settings_object();

        // 2. Let active script be the active script.
        auto* script = active_script();

        // 3. Let script execution context be null.
        // NB: We keep the Realm and ScriptOrModule fields of the execution context, which host_call_job_callback makes.
        GC::Ptr<JS::Realm> script_realm;
        JS::ScriptOrModule script_or_module;

        // 4. If active script is not null, set script execution context to a new JavaScript execution context, with its Function field set to null,
        //    its Realm field set to active script's settings object's realm, and its ScriptOrModule set to active script's record.
        if (script) {
            script_realm = &script->settings_object().realm();
            if (is<HTML::ClassicScript>(script)) {
                script_or_module = GC::Ref<JS::Script>(*as<HTML::ClassicScript>(script)->script_record());
            } else if (is<HTML::ModuleScript>(script)) {
                script_or_module = as<HTML::ModuleScript>(script)->record().visit(
                    [](Empty) -> JS::ScriptOrModule { return {}; },
                    [](auto& module) -> JS::ScriptOrModule { return GC::Ref<JS::Module> { module }; });
            } else {
                VERIFY_NOT_REACHED();
            }
        }

        // 5. Return the JobCallback Record { [[Callback]]: callable, [[HostDefined]]: { [[IncumbentSettings]]: incumbent settings, [[ActiveScriptContext]]: script execution context } }.
        auto& vm = JS::VM::the();
        auto host_defined = vm.heap().allocate<WebEngineCustomJobCallbackData>(incumbent_settings, script_realm, script_or_module);
        return JS::JobCallback::create(vm, callable, host_defined);
    };

    // 8.1.6.7.1 HostGetImportMetaProperties(moduleRecord), https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties
    vm.host_get_import_meta_properties = [](JS::SourceTextModule& module_record) {
        auto& realm = module_record.realm();
        auto& vm = realm.vm();

        // 1. Let moduleScript be moduleRecord.[[HostDefined]].
        auto& module_script = *HTML::script_from_host_defined(module_record.host_defined());

        // 2. Assert: moduleScript's base URL is not null, as moduleScript is a JavaScript module script.
        VERIFY(module_script.base_url().has_value());

        // 3. Let urlString be moduleScript's base URL, serialized.
        auto url_string = module_script.base_url()->serialize();

        // 4. Let steps be the following steps, given the argument specifier:
        auto steps = GC::create_function(GC::Heap::the(), GC::captures(realm, GC::Ref { module_script }), [](auto& realm, auto& module_script, JS::VM& vm) -> JS::ThrowCompletionOr<JS::Value> {
            auto specifier = vm.argument(0);

            // 1. Set specifier to ? ToString(specifier).
            auto specifier_string = TRY(specifier.to_utf16_string(vm));

            // 2. Let url be the result of resolving a module specifier given moduleScript and specifier.
            auto url = TRY(WebIDL::throw_dom_exception_if_needed(vm, realm, [&] {
                return HTML::resolve_module_specifier(*module_script, specifier_string);
            }));

            // 3. Return the serialization of url.
            return JS::PrimitiveString::create(vm, Utf16String::from_utf8(url.serialize()));
        });

        // 4. Let resolveFunction be ! CreateBuiltinFunction(steps, 1, "resolve", « »).
        auto resolve_function = JS::NativeFunction::create(realm, steps, 1, vm.names.resolve);

        // 5. Return « Record { [[Key]]: "url", [[Value]]: urlString }, Record { [[Key]]: "resolve", [[Value]]: resolveFunction } ».
        GC::RootHashMap<JS::PropertyKey, JS::Value> meta;
        meta.set("url"_utf16_fly_string, JS::PrimitiveString::create(vm, Utf16String::from_utf8(url_string)));
        meta.set("resolve"_utf16_fly_string, resolve_function);

        return meta;
    };

    // 8.1.6.7.2 HostGetSupportedImportAttributes(), https://html.spec.whatwg.org/multipage/webappapis.html#hostgetsupportedimportassertions
    vm.host_get_supported_import_attributes = []() -> Vector<Utf16String> {
        // 1. Return « "type" ».
        return { "type"_utf16 };
    };

    // 8.1.6.7.3 HostLoadImportedModule(referrer, moduleRequest, loadState, payload), https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule
    vm.host_load_imported_module = [](JS::ImportedModuleReferrer referrer, JS::ModuleRequest const& module_request, GC::Ptr<GC::Cell> load_state, JS::ImportedModulePayload payload) -> void {
        auto& vm = JS::VM::the();

        // 1. Let settingsObject be the current settings object.
        GC::Ref<HTML::EnvironmentSettingsObject> settings_object = HTML::current_settings_object();

        // 2. If settingsObject's global object implements WorkletGlobalScope or ServiceWorkerGlobalScope and loadState is undefined, then:
        auto const* global_object = wrappable_impl_from(&settings_object->global_object());
        if (global_object && (global_object->implements_interface("WorkletGlobalScope"_string) || global_object->implements_interface("ServiceWorkerGlobalScope"_string)) && !load_state) {
            // 1. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(a new TypeError)).
            auto completion = JS::throw_completion(JS::TypeError::create(settings_object->realm(), "Dynamic Import not available for Worklets or ServiceWorkers"_utf16));
            JS::finish_loading_imported_module(referrer, module_request, payload, completion);

            // 2. Return.
            return;
        }

        // 3. Let referencingScript be null.
        Optional<HTML::Script&> referencing_script;

        // 4. Let originalFetchOptions be the default script fetch options.
        auto original_fetch_options = HTML::default_script_fetch_options();

        // 5. Let fetchReferrer be "client".
        Fetch::Infrastructure::Request::ReferrerType fetch_referrer = Fetch::Infrastructure::Request::Referrer::Client;

        // 6. If referrer is a Script Record or a Cyclic Module Record, then:
        if (referrer.has<GC::Ref<JS::Script>>() || referrer.has<GC::Ref<JS::CyclicModule>>()) {
            // 1. Set referencingScript to referrer.[[HostDefined]].
            referencing_script = *HTML::script_from_host_defined(referrer.has<GC::Ref<JS::Script>>() ? referrer.get<GC::Ref<JS::Script>>()->host_defined() : referrer.get<GC::Ref<JS::CyclicModule>>()->host_defined());

            // 2. Set settingsObject to referencingScript's settings object.
            settings_object = referencing_script->settings_object();

            // 3. Set fetchReferrer to referencingScript's base URL.
            fetch_referrer = referencing_script->base_url().value();

            // 4. Set originalFetchOptions to referencingScript's fetch options.
            original_fetch_options = referencing_script->fetch_options();
        }

        // 7. If referrer is a Cyclic Module Record and moduleRequest is equal to the first element of referrer.[[RequestedModules]], then:
        if (referrer.has<GC::Ref<JS::CyclicModule>>()) {
            if (auto requested_modules = referrer.get<GC::Ref<JS::CyclicModule>>()->requested_modules(); !requested_modules.is_empty() && module_request == requested_modules.first()) {
                // 1. For each ModuleRequest record requested of referrer.[[RequestedModules]]:
                for (auto const& module_request : requested_modules) {
                    // 1. If moduleRequest.[[Attributes]] contains a Record entry such that entry.[[Key]] is not "type", then:
                    for (auto const& attribute : module_request.attributes) {
                        if (attribute.key == "type"sv)
                            continue;

                        // 1. Let error be a new SyntaxError exception.
                        auto error = JS::SyntaxError::create(settings_object->realm(), "Module request attributes must only contain a type attribute"_utf16);

                        // 2. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]] to error.
                        if (auto* load_state_as_fetch_context = as<HTML::FetchContext>(load_state.ptr());
                            load_state_as_fetch_context && load_state_as_fetch_context->error_to_rethrow.is_null()) {
                            load_state_as_fetch_context->error_to_rethrow = error;
                        }

                        // 3. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(error)).
                        JS::finish_loading_imported_module(referrer, module_request, payload, JS::throw_completion(error));

                        // 4. Return.
                        return;
                    }
                }

                // 2. Resolve a module specifier given referencingScript and moduleRequest.[[Specifier]], catching any
                //    exceptions. If they throw an exception, let resolutionError be the thrown exception.
                auto maybe_exception = HTML::resolve_module_specifier(referencing_script, module_request.module_specifier.view());

                // 3. If the previous step threw an exception, then:
                if (maybe_exception.is_exception()) {
                    // 1. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]] to resolutionError.
                    if (auto* load_state_as_fetch_context = as<HTML::FetchContext>(load_state.ptr());
                        load_state_as_fetch_context && load_state_as_fetch_context->error_to_rethrow.is_null()) {
                        load_state_as_fetch_context->error_to_rethrow = WebIDL::exception_to_throw_completion(vm, settings_object->realm(), maybe_exception.exception()).release_value();
                    }

                    // 2. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(resolutionError)).
                    auto completion = WebIDL::exception_to_throw_completion(JS::VM::the(), settings_object->realm(), maybe_exception.exception());
                    JS::finish_loading_imported_module(referrer, module_request, payload, completion);

                    // 3. Return.
                    return;
                }

                // 4. Let moduleType be the result of running the module type from module request steps given moduleRequest.
                auto module_type = HTML::module_type_from_module_request(module_request);

                // 5. If the result of running the module type allowed steps given moduleType and settingsObject is false, then:
                if (!HTML::module_type_allowed(settings_object, module_type)) {
                    // 1. Let error be a new TypeError exception.
                    auto error = JS::TypeError::create(settings_object->realm(), Utf16String::formatted("Module type '{}' is not supported", module_type));

                    // 2. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]] to error.
                    if (auto* load_state_as_fetch_context = as<HTML::FetchContext>(load_state.ptr());
                        load_state_as_fetch_context && load_state_as_fetch_context->error_to_rethrow.is_null()) {
                        load_state_as_fetch_context->error_to_rethrow = error;
                    }

                    // 3. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(error)).
                    JS::finish_loading_imported_module(referrer, module_request, payload, JS::throw_completion(error));

                    // 4. Return
                    return;
                }

                // NOTE: This step is essentially validating all of the requested module specifiers and type attributes
                //       when the first call to HostLoadImportedModule for a static module dependency list is made, to
                //       avoid further loading operations in the case any one of the dependencies has a static error. We
                //       treat a module with unresolvable module specifiers or unsupported type attributes the same as
                //       one that cannot be parsed; in both cases, a syntactic issue makes it impossible to ever
                //       contemplate linking the module later.
            }
        }

        // 8. Let url be the result of resolving a module specifier given referencingScript and moduleRequest.[[Specifier]],
        //    catching any exceptions. If they throw an exception, let resolutionError be the thrown exception.
        auto url = HTML::resolve_module_specifier(referencing_script, module_request.module_specifier.view());

        // 9. If the previous step threw an exception, then:
        if (url.is_exception()) {
            // 1. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]] to resolutionError.
            if (auto* load_state_as_fetch_context = as<HTML::FetchContext>(load_state.ptr());
                load_state_as_fetch_context && load_state_as_fetch_context->error_to_rethrow.is_null()) {
                load_state_as_fetch_context->error_to_rethrow = WebIDL::exception_to_throw_completion(vm, settings_object->realm(), url.exception()).release_value();
            }

            // 2. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(resolutionError)).
            auto completion = WebIDL::exception_to_throw_completion(JS::VM::the(), settings_object->realm(), url.exception());
            HTML::TemporaryExecutionContext context { *settings_object };
            JS::finish_loading_imported_module(referrer, module_request, payload, completion);

            // 3. Return.
            return;
        }

        // 10. Let fetchOptions be the result of getting the descendant script fetch options given originalFetchOptions, url, and settingsObject.
        auto fetch_options = HTML::get_descendant_script_fetch_options(original_fetch_options, url.value(), settings_object);

        // 11. Let destination be "script".
        auto destination = Fetch::Infrastructure::Request::Destination::Script;

        // 12. Let fetchClient be settingsObject.
        HTML::FetchClient fetch_client { settings_object };

        // 15. If loadState is not undefined, then:
        HTML::PerformTheFetchHook perform_fetch;
        if (load_state) {
            auto& fetch_context = static_cast<HTML::FetchContext&>(*load_state);

            // 1. Set destination to loadState.[[Destination]].
            destination = fetch_context.destination;

            // 2. Set fetchClient to loadState.[[FetchClient]].
            fetch_client = fetch_context.fetch_client;

            // For step 13
            perform_fetch = fetch_context.perform_fetch;
        }

        auto on_single_fetch_complete = HTML::create_on_fetch_script_complete(settings_object->heap(), GC::captures(referrer, settings_object, load_state, module_request, payload), [](auto& referrer, auto& settings_object, auto& load_state, auto& module_request, auto& payload, GC::Ptr<HTML::Script> const& module_script) -> void {
            auto& realm = settings_object->realm();
            // onSingleFetchComplete given moduleScript is the following algorithm:
            // 1. Let completion be null.
            // NOTE: Our JS::Completion does not support non JS::Value types for its [[Value]], a such we
            //       use JS::ThrowCompletionOr here.

            auto& vm = realm.vm();
            GC::Ptr<JS::Module> module = nullptr;

            auto completion = [&]() -> JS::ThrowCompletionOr<GC::Ref<JS::Module>> {
                // 2. If moduleScript is null, then set completion to ThrowCompletion(a new TypeError).
                if (!module_script) {
                    return JS::throw_completion(JS::TypeError::create(realm, Utf16String::formatted("Loading imported module '{}' failed.", module_request.module_specifier)));
                }
                // 3. Otherwise, if moduleScript's parse error is not null, then:
                else if (!module_script->parse_error().is_null()) {
                    // 1. Let parseError be moduleScript's parse error.
                    auto parse_error = module_script->parse_error();

                    // 2. Set completion to ThrowCompletion(parseError).
                    auto completion = JS::throw_completion(parse_error);

                    // 3. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]] to parseError.
                    if (auto* load_state_as_fetch_context = as<HTML::FetchContext>(load_state.ptr());
                        load_state_as_fetch_context && load_state_as_fetch_context->error_to_rethrow.is_null()) {
                        load_state_as_fetch_context->error_to_rethrow = parse_error;
                    }

                    return completion;
                }
                // 4. Otherwise, set completion to NormalCompletion(moduleScript's record).
                else {
                    module = static_cast<HTML::ModuleScript&>(*module_script).record().visit([](Empty) -> GC::Ptr<JS::Module> { return nullptr; }, [](GC::Ref<JS::Module> module) -> GC::Ptr<JS::Module> { return module; });
                    return JS::ThrowCompletionOr<GC::Ref<JS::Module>>(*module);
                }
            }();

            // 5. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, completion).
            // NON-STANDARD: To ensure that LibJS can find the module on the stack, we push a new execution context.

            auto& stack = vm.interpreter_stack();
            auto* stack_mark = stack.top();
            auto* module_execution_context = stack.allocate(0, ReadonlySpan<JS::Value> {}, 0);
            VERIFY(module_execution_context);
            module_execution_context->set_realm(realm);
            if (module)
                module_execution_context->set_script_or_module(GC::Ref { *module });
            vm.push_execution_context(*module_execution_context);

            JS::finish_loading_imported_module(referrer, module_request, payload, completion);

            vm.pop_execution_context();
            stack.deallocate(stack_mark);
        });

        // 16. Fetch a single imported module script given url, fetchClient, destination, fetchOptions, settingsObject, fetchReferrer,
        //     moduleRequest, and onSingleFetchComplete as defined below.
        //     If loadState is not undefined and loadState.[[PerformFetch]] is not null, pass loadState.[[PerformFetch]] along as well.
        HTML::fetch_single_imported_module_script(settings_object->realm(), url.release_value(), fetch_client, destination, fetch_options, settings_object, fetch_referrer, module_request, perform_fetch, on_single_fetch_complete);
    };

    vm.host_unrecognized_date_string = [logged_date_hashes = HashTable<u32> {}](Utf16View date) mutable {
        // Sites construct dates from empty strings on purpose, and retry one bad string on every mouse move, so each
        // nonempty string is logged once. Pages control how many distinct strings come, so the hashes kept are bounded.
        static constexpr size_t max_logged_date_hashes = 4096;
        auto hash = date.hash();
        if (date.is_empty() || logged_date_hashes.contains(hash))
            return;
        if (logged_date_hashes.size() >= max_logged_date_hashes)
            logged_date_hashes.clear();
        logged_date_hashes.set(hash);
        dbgln("Unable to parse date string: \"{}\"", date);
    };

    vm.host_resize_array_buffer = [default_host_resize_array_buffer = move(vm.host_resize_array_buffer)](JS::ArrayBuffer& buffer, size_t new_byte_length) -> JS::ThrowCompletionOr<JS::HandledByHost> {
        auto wasm_handled = TRY(WebAssembly::host_resize_array_buffer(JS::VM::the(), buffer, new_byte_length));
        if (wasm_handled == JS::HandledByHost::Handled)
            return JS::HandledByHost::Handled;

        return default_host_resize_array_buffer(buffer, new_byte_length);
    };

    vm.host_grow_shared_array_buffer = [default_host_grow_shared_array_buffer = move(vm.host_grow_shared_array_buffer)](JS::ArrayBuffer& buffer, size_t new_byte_length) -> JS::ThrowCompletionOr<JS::HandledByHost> {
        auto wasm_handled = TRY(WebAssembly::host_grow_shared_array_buffer(JS::VM::the(), buffer, new_byte_length));
        if (wasm_handled == JS::HandledByHost::Handled)
            return JS::HandledByHost::Handled;

        return default_host_grow_shared_array_buffer(buffer, new_byte_length);
    };
}

extern "C" void web_rust_shut_down_agent(JSVM*);

void shut_down_agent()
{
    auto& vm = JS::VM::the();

    // NB: A window agent lives as long as its process does.
    VERIFY(&vm != main_thread_vm_ptr().ptr());

    auto& agent = static_cast<HTML::Agent&>(*vm.agent());
    agent.detach_script_abort_handle();

    // What the agent keeps outside its heap refers to cells in it, so that goes while the heap is alive.
    Platform::discard_thread_pool_completions();
    Fetch::Fetching::disarm_all_body_stream_wakes();
    ServiceWorker::clear_service_worker_container_ready_promise_caches();
    FileAPI::forget_blob_url_store_of_this_agent();
    Fetch::Fetching::clear_http_memory_cache();
    ServiceWorker::forget_job_queues_of_this_agent();
    ServiceWorker::Registration::forget_registrations_of_this_agent();

    // An event that is still queued can hold roots as well, and a stopped request only lets go of its roots in one. As
    // the task queues discard everything by now, no script runs from these. What a deferred invocation of LibWeb or a
    // command to the agent's fetch executor is for has to go undone, as the worker that it was for has run its closing
    // steps.
    agent.fetch_executor->shutdown();
    Platform::EventLoopPlugin::set_discard_deferred_invocations_on_this_thread(true);
    auto& event_queue = Core::ThreadEventQueue::current();
    for (;;) {
        if (ResourceLoader::is_initialized())
            ResourceLoader::the().stop_all_requests();
        Fetch::Engine::WholeBodyTransport::stop_all_on_this_thread();
        if (!event_queue.has_pending_events())
            break;
        event_queue.process();
    }
    Platform::EventLoopPlugin::set_discard_deferred_invocations_on_this_thread(false);

    web_rust_shut_down_agent(JS::HostABI::vm_to_abi(vm));
    ResourceLoader::shut_down();
    Platform::ImageCodecPlugin::shut_down();

    // NB: The VM stays reachable while it is destroyed, as the finalizers of the cells in its heap use it.
    vm.unref();

    // NB: What this agent used is of no use to this process unless another worker comes along, which may be never. What
    //     this thread's allocator still holds goes back when the thread exits.
    Fetch::Engine::WholeBodyTransport::forget_all_on_this_thread();
    ak_kmalloc_collect();
    ladybird_did_end_short_lived_thread();

    --s_worker_agent_count;
}

size_t worker_agent_count()
{
    return s_worker_agent_count;
}

JS::VM& main_thread_vm()
{
    auto* vm = main_thread_vm_ptr().ptr();
    VERIFY(vm);
    VERIFY(&JS::VM::the() == vm);
    return *vm;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-new-javascript-realm
// NB: agent is given as its agent cluster's cross-origin isolation mode, which is all these steps read of it.
NonnullOwnPtr<JS::ExecutionContext> create_a_new_javascript_realm(JS::VM& vm, HTML::CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, Function<GC::Ref<JS::Object>(JS::Realm&)> create_global_object, Function<GC::Ref<JS::Object>(JS::Realm&)> create_global_this_value)
{
    // 1. Perform InitializeHostDefinedRealm() with the provided customizations for creating the global object and the global this binding.
    // 2. Let realm execution context be the running JavaScript execution context.
    auto realm_execution_context = MUST(JS::Realm::initialize_host_defined_realm(vm, move(create_global_object), move(create_global_this_value)));

    // 3. Remove realm execution context from the JavaScript execution context stack.
    auto* popped_execution_context = vm.pop_execution_context();
    VERIFY(popped_execution_context == realm_execution_context.ptr());

    // 4. Let realm be realm execution context's Realm component.
    auto& realm = *realm_execution_context->realm();

    // 5. If agent's agent cluster's cross-origin isolation mode is "none":
    if (agent_cluster_cross_origin_isolation_mode == HTML::CrossOriginIsolationMode::None) {
        // 1. Let global be realm's global object.
        auto& global = realm.global_object();

        // 2. Let status be ! global.[[Delete]]("SharedArrayBuffer").
        auto status = MUST(global.internal_delete(vm.names.SharedArrayBuffer));

        // 3. Assert: status is true.
        VERIFY(status);
    }

    // 6. Return realm execution context.
    return realm_execution_context;
}

// Test and tooling callers may use these helpers before the browser process has
// installed its normal event-loop plugin and main-thread VM.
static void ensure_main_thread_vm_initialized()
{
    if (main_thread_vm_ptr())
        return;

    Platform::EventLoopPlugin::install(*new Platform::EventLoopPlugin);
    initialize_agent(HTML::AgentType::SimilarOriginWindow);
}

GC::Ref<JS::Realm> create_a_simple_javascript_realm()
{
    ensure_main_thread_vm_initialized();

    static auto& principal_realm = *new GC::Root<JS::Realm>;
    if (!principal_realm) {
        auto depth = main_thread_vm().execution_context_stack().size();
        principal_realm = create_a_principal_javascript_realm();
        while (main_thread_vm().execution_context_stack().size() > depth)
            main_thread_vm().pop_execution_context();
    }

    auto& vm = main_thread_vm();
    GC::Ptr<HTML::Window> window;
    GC::Ptr<JS::HostObject> global_this;
    auto execution_context = create_a_new_javascript_realm(
        vm,
        HTML::CrossOriginIsolationMode::None,
        [&](JS::Realm& realm) -> GC::Ref<JS::Object> {
            window = HTML::Window::create();
            global_this = create_global_object_wrapper(realm, GC::Ref { *window });
            return global_this.as_nonnull();
        },
        [&](JS::Realm&) -> GC::Ref<JS::Object> {
            return global_this.as_nonnull();
        });

    auto& realm = *execution_context->realm();
    auto intrinsics = realm.create<Intrinsics>(realm);
    auto wrapper_world = GC::Heap::the().allocate<WrapperWorld>(WrapperWorld::Type::Internal);
    realm.set_host_defined(realm.heap().allocate<HostDefined>(intrinsics, *wrapper_world, *principal_realm));
    cache_global_object_wrapper(realm);

    // Keep the test realm alive and current for the lifetime of this VM.
    vm.push_execution_context(*execution_context.leak_ptr());
    return realm;
}

namespace {

class HeadlessPageClient final : public PageClient {
    GC_CELL(HeadlessPageClient, PageClient);
    GC_DECLARE_ALLOCATOR(HeadlessPageClient);

public:
    static GC::Ref<HeadlessPageClient> create()
    {
        return GC::Heap::the().allocate<HeadlessPageClient>();
    }

    virtual Web::PageId id() const override { return Web::PageId { 0 }; }
    // This page never talks to a UI process, so its ids only need to be unique within it.
    virtual HTML::CrossProcessId allocate_cross_process_id() override { return m_cross_process_id_allocator.allocate(); }
    virtual Page& page() override { return *m_page; }
    virtual Page const& page() const override { return *m_page; }
    virtual bool is_connection_open() const override { return false; }
    virtual Gfx::Palette palette() const override { return Gfx::Palette(*m_palette_impl); }
    virtual DevicePixelRect screen_rect() const override { return {}; }
    virtual double zoom_level() const override { return 1.0; }
    virtual double device_pixel_ratio() const override { return 1.0; }
    virtual double device_pixels_per_css_pixel() const override { return 1.0; }
    virtual CSS::PreferredColorScheme preferred_color_scheme() const override { return CSS::PreferredColorScheme::Auto; }
    virtual CSS::PreferredContrast preferred_contrast() const override { return CSS::PreferredContrast::NoPreference; }
    virtual CSS::PreferredMotion preferred_motion() const override { return CSS::PreferredMotion::NoPreference; }
    virtual size_t screen_count() const override { return 1; }
    virtual Queue<QueuedInputEvent>& input_event_queue() override { return m_input_event_queue; }
    virtual void report_finished_handling_input_event(Web::PageId, u64, EventResult) override { }
    virtual void request_frame() override { }
    virtual void request_file(FileRequest) override { }
    virtual bool is_headless() const override { return true; }

    GC::Ptr<Page> m_page;

private:
    HeadlessPageClient()
    {
        auto buffer = MUST(Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme)));
        m_palette_impl = Gfx::PaletteImpl::create_with_anonymous_buffer(buffer);
    }

    virtual void visit_edges(JS::Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_page);
    }

    RefPtr<Gfx::PaletteImpl> m_palette_impl;
    Queue<QueuedInputEvent> m_input_event_queue;
    HTML::CrossProcessIdAllocator m_cross_process_id_allocator { .namespace_id = NumericLimits<u64>::max() };
};

GC_DEFINE_ALLOCATOR(HeadlessPageClient);

}

GC::Ref<JS::Realm> create_a_principal_javascript_realm()
{
    ensure_main_thread_vm_initialized();

    auto page_client = HeadlessPageClient::create();
    auto page = Page::create(*page_client);
    page_client->m_page = page;

    GC::Ptr<HTML::Window> window;
    GC::Ptr<JS::HostObject> global_this;
    auto execution_context = create_a_new_javascript_realm(
        main_thread_vm(),
        HTML::CrossOriginIsolationMode::None,
        [&](JS::Realm& realm) -> GC::Ref<JS::Object> {
            window = HTML::Window::create();
            global_this = create_global_object_wrapper(realm, GC::Ref { *window });
            return global_this.as_nonnull();
        },
        [&](JS::Realm&) -> GC::Ref<JS::Object> {
            return global_this.as_nonnull();
        });

    auto realm = execution_context->realm();
    HTML::WindowEnvironmentSettingsObject::setup(
        *page,
        URL::about_blank(),
        move(execution_context),
        nullptr,
        URL::about_blank(),
        URL::Origin::create_opaque(),
        {},
        HTML::CrossOriginIsolationMode::None);

    auto& settings = principal_host_defined_environment_settings_object(*realm);
    main_thread_vm().push_execution_context(settings.realm_execution_context());
    return *realm;
}

}
