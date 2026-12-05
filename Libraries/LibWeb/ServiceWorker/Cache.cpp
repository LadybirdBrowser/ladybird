/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/NeverDestroyed.h>
#include <AK/Queue.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibGC/Heap.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/Root.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>

// The requests, responses and fetches that the Cache and CacheStorage objects in Bindings/Rust/src/service_worker/
// work with, which are C++ objects.

namespace Web::ServiceWorker {

using Fetch::Infrastructure::Request;
using Fetch::Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/service_worker/cache_storage.rs.
CacheStorage* web_rust_service_worker_cache_storage_create();

// Defined in Bindings/Rust/src/service_worker/cache.rs.
void web_rust_service_worker_cache_process_response(void* fetch, ResponseView*);

// Declared in Bindings/Rust/src/service_worker/cache.rs.
bool web_service_worker_request_method_is_get(Request*);
bool web_service_worker_request_url_is_http_or_https(Request*);
void web_service_worker_request_opt_out_of_service_workers_if_needed(Request*);
bool web_service_worker_response_for_each_vary_header(ResponseView*, void* context, bool (*callback)(void*, ReadonlyBytes field_value));
Fetch::Infrastructure::FetchController* web_service_worker_fetch(void* realm, Request*, void* fetch);

struct FfiCacheBatchOperation {
    u8 type;
    bool ignore_search;
    bool ignore_method;
    bool ignore_vary;
    Request* request;
    GC::Ptr<ResponseView> response;
};

// Declared in Bindings/Rust/src/service_worker/cache.rs and cache_storage.rs.
void web_service_worker_cache_storage_name_operation(void* realm, u64 request_id, u8 operation, u16 const* cache_name, size_t cache_name_length);
void web_service_worker_cache_storage_match(void* realm, u64 request_id, Request*, bool ignore_search, bool ignore_method, bool ignore_vary, bool has_cache_name, u16 const* cache_name, size_t cache_name_length);
void web_service_worker_cache_query(void* realm, u64 request_id, u64 cache_id, u8 kind, Request*, bool ignore_search, bool ignore_method, bool ignore_vary);
void web_service_worker_cache_batch(void* realm, u64 request_id, u64 cache_id, void* cache_object, FfiCacheBatchOperation const* operations, size_t operation_count);
void web_service_worker_cache_object_was_collected(u64 object_id);

// Defined in Bindings/Rust/src/service_worker/cache.rs.
void web_rust_service_worker_cache_operation_failed(JSVM*, u64 request_id, u8 error);
void web_rust_service_worker_cache_operation_finished_with_boolean(JSVM*, u64 request_id, bool);
void web_rust_service_worker_cache_operation_finished_with_cache(JSVM*, u64 request_id, u64 cache_id, u64 object_id);
void web_rust_service_worker_cache_operation_finished_with_names(JSVM*, u64 request_id, ReadonlySpan<ReadonlySpan<u16>>);
void web_rust_service_worker_cache_operation_finished_with_items(JSVM*, u64 request_id, ReadonlySpan<Request*> requests, ReadonlySpan<GC::Ref<ResponseView>> responses);
}

GC::Ref<CacheStorage> CacheStorage::create()
{
    return *web_rust_service_worker_cache_storage_create();
}

bool web_service_worker_request_method_is_get(Request* request)
{
    return request->method() == "GET"sv;
}

bool web_service_worker_request_url_is_http_or_https(Request* request)
{
    return request->url().scheme().is_one_of("http"sv, "https"sv);
}

void web_service_worker_request_opt_out_of_service_workers_if_needed(Request* request)
{
    auto client = Fetch::Fetching::resolve_client(*request);
    if (client && is<Web::ServiceWorker::ServiceWorkerGlobalScope>(client->global_object_impl()))
        request->set_service_workers_mode(Request::ServiceWorkersMode::None);
}

bool web_service_worker_response_for_each_vary_header(ResponseView* response, void* context, bool (*callback)(void*, ReadonlyBytes field_value))
{
    auto completed = true;
    response->header_list()->for_each_vary_header([&](StringView field_value) {
        if (callback(context, field_value.bytes()))
            return IterationDecision::Continue;
        completed = false;
        return IterationDecision::Break;
    });
    return completed;
}

// Fetches the request, and hands the response to processResponse of the fetch, a cell of the Rust caller.
Fetch::Infrastructure::FetchController* web_service_worker_fetch(void* realm, Request* request, void* fetch)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    GC::Ref<GC::Cell> fetch_cell = *static_cast<GC::Cell*>(fetch);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(fetch_cell), [](auto& fetch, GC::Ref<ResponseView> response) {
        web_rust_service_worker_cache_process_response(fetch.ptr(), response.ptr());
    });
    return Fetch::Fetching::fetch(js_realm, *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

static auto& realms_of_pending_operations()
{
    static thread_local NeverDestroyed<HashMap<u64, GC::Root<JS::Realm>>> realms;
    return *realms;
}

// The Cache objects of this thread's agent. The Hub keeps a request response list that has lost its name for as long as
// one of them represents it, so it is told of each that is collected.
struct CacheObject {
    HTML::EnvironmentId environment_id;
    CacheId cache_id { 0 };
};

struct CacheObjects {
    u64 next_object_id { 0 };
    HashMap<u64, CacheObject> live;
    Vector<CacheObject> collected;
    bool is_telling_the_hub { false };
};

static CacheObjects& cache_objects()
{
    static thread_local NeverDestroyed<CacheObjects> objects;
    return *objects;
}

void forget_pending_cache_storage_operations_of_this_agent()
{
    realms_of_pending_operations().clear();
    cache_objects().live.clear();
    cache_objects().collected.clear();
}

static void tell_the_hub_of_collected_cache_objects()
{
    auto& objects = cache_objects();
    objects.is_telling_the_hub = false;
    auto collected = move(objects.collected);
    while (!collected.is_empty()) {
        auto environment_id = collected.first().environment_id;
        Vector<CacheId> cache_ids;
        collected.remove_all_matching([&](auto const& object) {
            if (object.environment_id != environment_id)
                return false;
            cache_ids.append(object.cache_id);
            return true;
        });

        // The Hub lets go of everything that an environment represented when the environment is discarded.
        auto settings = HTML::environment_settings_object_with_id(environment_id);
        if (!settings)
            continue;
        Bindings::principal_host_defined_page(settings->realm()).client().page_did_release_cache_objects(environment_id, cache_ids);
    }
}

// The collector calls this as it finalizes a Cache object, so it only notes the object.
void web_service_worker_cache_object_was_collected(u64 object_id)
{
    auto& objects = cache_objects();
    auto object = objects.live.take(object_id);
    if (!object.has_value())
        return;
    objects.collected.append(object.release_value());
    if (!exchange(objects.is_telling_the_hub, true))
        Core::deferred_invoke([] { tell_the_hub_of_collected_cache_objects(); });
}

static CacheQueryParameters query_parameters(bool ignore_search, bool ignore_method, bool ignore_vary)
{
    return { .ignore_search = ignore_search, .ignore_method = ignore_method, .ignore_vary = ignore_vary };
}

// A description is the IPC encoding of a fetch event's request or response, which only a client's process reads.
template<typename T>
static ByteBuffer description_of(T const& value)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(value));
    return MUST(ByteBuffer::copy(message.data().span()));
}

template<typename T>
static ErrorOr<T> described_by(ByteBuffer const& description)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { description.bytes() };
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

static CachedRequest cached_request_from(Request const& request)
{
    // NB: A request that add() or addAll() fetched keeps the URL it was made with, wherever it was redirected to.
    auto description = describe_request(request);
    description.url_list = request.url_list();
    description.redirect_chain = request.redirect_chain();
    return {
        .method = request.method(),
        .url_list = request.url_list(),
        .header_list = request.header_list()->headers(),
        .description = description_of(description),
    };
}

static CachedResponse cached_response_from(ResponseView const& response)
{
    return {
        .filtered_header_list = response.header_list()->headers(),
        .description = description_of(describe_response(*response.record())),
        .body = {},
    };
}

static Utf16String cache_name_from(u16 const* cache_name, size_t length)
{
    if (!cache_name || length == 0)
        return {};
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(cache_name), length });
}

// The Hub holds the caches, and runs the steps of the methods that work on them.
static void perform(void* realm_pointer, u64 request_id, CacheStorageRequest request)
{
    auto& realm = *static_cast<JS::Realm*>(realm_pointer);
    realms_of_pending_operations().set(request_id, GC::make_root(realm));
    auto& settings = HTML::principal_realm_settings_object(realm);
    if (Bindings::principal_host_defined_page(realm).client().page_did_request_cache_storage_operation(settings.id, request_id, request) == HubWillReply::Yes)
        return;

    // Without a Hub to hold the caches, there are none to use.
    HTML::queue_global_task(HTML::Task::Source::DOMManipulation, settings, GC::create_function(realm.heap(), GC::captures(request_id), [](auto& request_id) {
        cache_storage_operation_finished(request_id, CacheStorageError::SecurityError);
    }));
}

void web_service_worker_cache_storage_name_operation(void* realm, u64 request_id, u8 operation, u16 const* cache_name, size_t cache_name_length)
{
    perform(realm, request_id,
        { CacheStorageNameRequest {
            .operation = static_cast<CacheStorageNameOperation>(operation),
            .cache_name = cache_name_from(cache_name, cache_name_length),
        } });
}

void web_service_worker_cache_storage_match(void* realm, u64 request_id, Request* request, bool ignore_search, bool ignore_method, bool ignore_vary, bool has_cache_name, u16 const* cache_name, size_t cache_name_length)
{
    perform(realm, request_id,
        { CacheStorageMatchRequest {
            .request = cached_request_from(*request),
            .options = query_parameters(ignore_search, ignore_method, ignore_vary),
            .cache_name = has_cache_name ? Optional<Utf16String> { cache_name_from(cache_name, cache_name_length) } : Optional<Utf16String> {},
        } });
}

void web_service_worker_cache_query(void* realm, u64 request_id, u64 cache_id, u8 kind, Request* request, bool ignore_search, bool ignore_method, bool ignore_vary)
{
    perform(realm, request_id,
        { CacheQueryRequest {
            .cache = cache_id,
            .kind = static_cast<CacheQueryKind>(kind),
            .request = request ? Optional<CachedRequest> { cached_request_from(*request) } : Optional<CachedRequest> {},
            .options = query_parameters(ignore_search, ignore_method, ignore_vary),
        } });
}

namespace {

struct PendingBatch final : public RefCounted<PendingBatch> {
    GC_HOLDS_NO_CELL_EDGES;

    u64 request_id { 0 };
    CacheBatchRequest request;
    size_t bodies_to_read { 0 };
    bool failed { false };

    // The Cache object of the batch, which is collected no earlier than the Hub has the batch.
    GC::Root<GC::Cell> cache_object;
};

}

static void body_of_batch_was_read(void* realm, PendingBatch& batch)
{
    if (batch.failed || --batch.bodies_to_read > 0)
        return;
    perform(realm, batch.request_id, { move(batch.request) });
}

// https://w3c.github.io/ServiceWorker/#batch-cache-operations-algorithm
void web_service_worker_cache_batch(void* realm_pointer, u64 request_id, u64 cache_id, void* cache_object, FfiCacheBatchOperation const* operations, size_t operation_count)
{
    auto& realm = *static_cast<JS::Realm*>(realm_pointer);
    auto batch = adopt_ref(*new PendingBatch);
    batch->request_id = request_id;
    batch->request.cache = cache_id;
    batch->cache_object = GC::make_root(*static_cast<GC::Cell*>(cache_object));

    // NB: The batch counts as one more body until every operation is described, so that a body that is read at once
    //     does not send the batch early.
    batch->bodies_to_read = 1;
    for (auto const& operation : ReadonlySpan<FfiCacheBatchOperation> { operations, operation_count }) {
        CacheBatchOperationDescriptor descriptor {
            .type = static_cast<CacheBatchOperationType>(operation.type),
            .request = cached_request_from(*operation.request),
            .response = {},
            .options = query_parameters(operation.ignore_search, operation.ignore_method, operation.ignore_vary),
        };
        auto index = batch->request.operations.size();
        auto response = operation.response;
        if (response)
            descriptor.response = cached_response_from(*response);
        batch->request.operations.append(move(descriptor));

        // https://w3c.github.io/ServiceWorker/#cache-put
        // 11.3. Set bodyReadPromise to the result of reading all bytes from reader.
        // NB: The Hub holds the bytes of a cached response's body, so the body is read to its end here. An
        //     opaque filtered response has no body, and the body of its internal response is cached.
        auto body = response ? response->unsafe_response()->body() : nullptr;
        if (!body)
            continue;
        ++batch->bodies_to_read;
        auto process_body = GC::create_function(realm.heap(), GC::captures(GC::Ref { realm }, batch, index), [](auto& realm, auto& batch, auto& index, ByteBuffer bytes) {
            batch->request.operations[index].response->body = move(bytes);
            body_of_batch_was_read(realm.ptr(), *batch);
        });
        auto process_body_error = GC::create_function(realm.heap(), GC::captures(batch), [](auto& batch, Streams::StreamError) {
            if (exchange(batch->failed, true))
                return;
            realms_of_pending_operations().remove(batch->request_id);
            web_rust_service_worker_cache_operation_failed(JS::HostABI::vm_to_abi(JS::VM::the()), batch->request_id, to_underlying(CacheStorageError::TypeError));
        });
        body->fully_read(HTML::principal_realm_settings_object(realm), process_body, process_body_error, GC::Ref { HTML::principal_realm_settings_object(realm) });
    }
    body_of_batch_was_read(&realm, *batch);
}

void cache_storage_operation_finished(u64 request_id, CacheStorageResult result)
{
    auto* vm = JS::HostABI::vm_to_abi(JS::VM::the());
    auto realm = realms_of_pending_operations().take(request_id);
    if (!realm.has_value())
        return;
    result.visit(
        [&](CacheStorageError error) { web_rust_service_worker_cache_operation_failed(vm, request_id, to_underlying(error)); },
        [&](bool boolean) { web_rust_service_worker_cache_operation_finished_with_boolean(vm, request_id, boolean); },
        [&](CacheStorageOpenedCache const& opened_cache) {
            auto& objects = cache_objects();
            auto object_id = ++objects.next_object_id;
            objects.live.set(object_id, { HTML::principal_realm_settings_object(**realm).id, opened_cache.cache });
            web_rust_service_worker_cache_operation_finished_with_cache(vm, request_id, opened_cache.cache, object_id);
        },
        [&](CacheStorageNames const& names) {
            Vector<Vector<u16>> code_units;
            Vector<ReadonlySpan<u16>> spans;
            for (auto const& name : names.names) {
                Vector<u16> units;
                auto view = name.utf16_view();
                for (size_t i = 0; i < view.length_in_code_units(); ++i)
                    units.append(view.code_unit_at(i));
                code_units.append(move(units));
            }
            for (auto const& units : code_units)
                spans.append(units.span());
            web_rust_service_worker_cache_operation_finished_with_names(vm, request_id, spans.span());
        },
        [&](CacheStorageItems& items) {
            HTML::TemporaryExecutionContext const execution_context { **realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
            Vector<Request*> requests;
            GC::RootVector<GC::Ref<ResponseView>> responses;
            for (auto& item : items.items) {
                // Another process of the partition wrote the descriptions.
                auto request_description = described_by<FetchEventRequest>(item.request.description);
                auto response_description = described_by<FetchEventResponse>(item.response.description);
                if (request_description.is_error() || response_description.is_error())
                    continue;
                GC::Ptr<ResponseView> response;
                if (response_description.value().type == Fetch::Infrastructure::Response::Type::Error) {
                    response = ResponseView::network_error("The cached response is a network error"_string);
                } else {
                    auto internal_response = internal_response_from(response_description.value());
                    if (item.response.body.has_value()) {
                        auto length = item.response.body->size();
                        internal_response->set_body(Fetch::Infrastructure::ResponseBody { Core::ImmutableBytes::adopt(item.response.body.release_value()), length });
                    }
                    response = ResponseView::create(HTML::principal_realm_settings_object(**realm), response_of_type(response_description.value().type, move(internal_response)));
                }
                responses.append(*response);

                // Rust adopts the reference to the request.
                requests.append(&request_from(request_description.release_value()).leak_ref());
            }
            web_rust_service_worker_cache_operation_finished_with_items(vm, request_id, requests.span(), responses.span());
        });
}

}
