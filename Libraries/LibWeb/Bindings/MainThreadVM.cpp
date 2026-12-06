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
#include <LibJS/Module.h>
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/Environment.h>
#include <LibJS/Runtime/GlobalEnvironment.h>
#include <LibJS/Runtime/VM.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/Bindings/Element.h>
#include <LibWeb/Bindings/HostDefined.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/WindowExposedInterfaces.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Script.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Scripting/WorkerAgent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HTML/WorkletGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/ServiceWorker/Job.h>
#include <LibWeb/ServiceWorker/Registration.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/KeywordSources.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>

namespace Web::Bindings {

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

// NB: The Rust bindings install the host hooks of asynchronous atomic waits, in
//     Libraries/LibWeb/Bindings/Rust/src/html/async_wait_hooks.rs, which schedule their jobs with these.
struct AsyncWaitEventLoop {
    AK_ALLOC_WITH_KMALLOC;
    NonnullRefPtr<Core::WeakEventLoopReference> loop;
};

extern "C" {

void web_html_async_wait_post_to_event_loop(AsyncWaitEventLoop*, void* context, void (*run)(void*), void (*release)(void*));
void web_html_async_wait_destroy_event_loop(AsyncWaitEventLoop*);
i32 web_html_async_wait_run_steps_after_a_timeout(Wrappable* global, i32 milliseconds, GC::Cell*, void (*steps)(void*));
void web_html_async_wait_cancel_timeout(Wrappable* global, i32 timer);

void web_html_async_wait_post_to_event_loop(AsyncWaitEventLoop* event_loop, void* context, void (*run)(void*), void (*release)(void*))
{
    // NB: The context is released once, whether the event loop runs the steps or drops them.
    struct PostedContext {
        AK_ALLOC_WITH_KMALLOC;
        void* context;
        void (*release)(void*);
        ~PostedContext() { release(context); }
    };
    auto posted_context = make<PostedContext>(context, release);
    event_loop->loop->deferred_invoke([posted_context = move(posted_context), run] {
        run(posted_context->context);
    });
}

void web_html_async_wait_destroy_event_loop(AsyncWaitEventLoop* event_loop)
{
    delete event_loop;
}

i32 web_html_async_wait_run_steps_after_a_timeout(Wrappable* global, i32 milliseconds, GC::Cell* cell, void (*steps)(void*))
{
    auto timeout_step = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    });
    if (auto* worklet = as_if<HTML::WorkletGlobalScope>(*global))
        return worklet->run_steps_after_a_timeout(milliseconds, timeout_step);
    if (auto* window = as_if<HTML::Window>(*global))
        return window->run_steps_after_a_timeout(milliseconds, timeout_step);
    return as<HTML::WorkerGlobalScope>(*global).run_steps_after_a_timeout(milliseconds, timeout_step);
}

void web_html_async_wait_cancel_timeout(Wrappable* global, i32 timer)
{
    if (auto* worklet = as_if<HTML::WorkletGlobalScope>(*global))
        worklet->cancel_timeout_steps(timer);
    else if (auto* window = as_if<HTML::Window>(*global))
        window->cancel_timeout_steps(timer);
    else
        as<HTML::WorkerGlobalScope>(*global).cancel_timeout_steps(timer);
}
}

// NB: The Rust bindings implement the microtask queue and the host hooks of promise jobs, in
//     Libraries/LibWeb/Bindings/Rust/src/html/microtask_queue.rs, which this sets up for the agent.
extern "C" void web_html_initialize_agent(HTML::EventLoop&, HTML::MicrotaskCheckpointState&, AsyncWaitEventLoop*);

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
    auto& event_loop = *static_cast<HTML::Agent&>(*vm.agent()).event_loop;
    auto* async_wait_event_loop = Core::EventLoop::is_running() ? new AsyncWaitEventLoop { Core::EventLoop::current_weak() } : nullptr;
    web_html_initialize_agent(event_loop, event_loop.microtask_checkpoint_state(), async_wait_event_loop);

    vm.heap().set_should_collect_on_every_allocation(s_collect_garbage_on_every_allocation);

    // A window agent has the main thread, whose priority its process sets. Workers run below it, at what a worker
    // process would give its own main thread.
    if (type != HTML::AgentType::SimilarOriginWindow) {
        if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInitiated); result.is_error())
            warnln("Could not set the QoS of an agent's thread: {}", result.error());
    }

    // NOTE: We intentionally leak the JavaScript VM, unless the agent is shut down.
    //       This avoids doing an exhaustive garbage collection on process exit.
    vm.ref();
}

extern "C" void web_rust_shut_down_agent();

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

    web_rust_shut_down_agent();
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

// Until cache_global_object_wrapper() runs for its realm, a new realm is reachable only through the realm execution
// context that creating it returned, which the GC does not see once it is off the execution context stack. Its global
// object wrapper keeps it alive through the wrapper's shape, so the wrapper stays rooted until then. The realm's agent
// holds the root, so that a realm whose setup never finishes does not leave a root behind that outlives its VM's heap.
static Vector<GC::Root<JS::HostObject>>& global_object_wrappers_of_realms_being_set_up(JS::Realm& realm)
{
    return static_cast<HTML::Agent&>(*realm.vm().agent()).global_object_wrappers_of_realms_being_set_up;
}

static GC::Ref<JS::HostObject> create_global_object_wrapper(JS::Realm& wrapper_realm, GC::Ref<Wrappable> wrappable)
{
    // NB: HostDefined is not installed yet, so the wrapper is created first and cache_global_object_wrapper() must be
    //     called after the caller installs HostDefined for the new realm.
    VERIFY(!wrapper_realm.host_defined());
    auto wrapper = wrappable->create_wrapper(wrapper_realm);
    global_object_wrappers_of_realms_being_set_up(wrapper_realm).append(GC::make_root(wrapper));
    return wrapper;
}

// NB: Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" void web_bindings_remember_global_object_wrapper(void* realm);

void cache_global_object_wrapper(JS::Realm& realm)
{
    web_bindings_remember_global_object_wrapper(&realm);

    auto& global_object = realm.global_object();
    global_object_wrappers_of_realms_being_set_up(realm).remove_all_matching([&](auto const& wrapper) {
        return wrapper.ptr() == &global_object;
    });
}

// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-new-javascript-realm
// NB: agent is given as its agent cluster's cross-origin isolation mode, which is all these steps read of it, and is
//     the agent of the current thread. The customizations are given as the object that the global object wraps, and
//     the browsing context whose WindowProxy object is the global this binding, if any.
NonnullOwnPtr<JS::ExecutionContext> create_a_new_javascript_realm(HTML::CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, GC::Ref<Wrappable> global, GC::Ptr<HTML::BrowsingContext> browsing_context, GC::Ptr<WrapperWorld> wrapper_world)
{
    auto& vm = JS::VM::the();

    auto create_global_object = [&](JS::Realm& realm) -> GC::Ref<JS::Object> {
        // NB: A browsing context without a WindowProxy gets one in the new realm, before the global object exists.
        if (browsing_context && !wrapper_world && !browsing_context->window_proxy())
            browsing_context->set_window_proxy(HTML::WindowProxy::create(realm));
        return create_global_object_wrapper(realm, global);
    };
    Function<GC::Ref<JS::Object>(JS::Realm&)> create_global_this_value;
    if (browsing_context) {
        create_global_this_value = [&](JS::Realm& realm) -> GC::Ref<JS::Object> {
            if (wrapper_world)
                return browsing_context->window_proxy_for(*wrapper_world, realm)->object();
            return browsing_context->window_proxy()->object();
        };
    }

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
    auto execution_context = create_a_new_javascript_realm(HTML::CrossOriginIsolationMode::None, HTML::Window::create());

    auto& realm = *execution_context->realm();
    auto wrapper_world = GC::Heap::the().allocate<WrapperWorld>(WrapperWorld::Type::Internal);
    realm.set_host_defined(realm.heap().allocate<HostDefined>(*wrapper_world, *principal_realm));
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

    virtual void visit_edges(GC::Cell::Visitor& visitor) override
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

    auto execution_context = create_a_new_javascript_realm(HTML::CrossOriginIsolationMode::None, HTML::Window::create());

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
