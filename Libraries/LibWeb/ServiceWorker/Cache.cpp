/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibGC/Heap.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/Root.h>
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
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>

// The requests, responses and fetches that the Cache and CacheStorage objects in Bindings/Rust/src/service_worker/
// work with, which are C++ objects.

namespace Web::ServiceWorker {

using Fetch::Infrastructure::Request;
using Fetch::Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/service_worker/cache.rs.
void web_rust_service_worker_cache_process_response(void* fetch, ResponseView*);
Streams::ReadableStream* web_rust_service_worker_cache_create_body_stream(void* fetch);

// Declared in Bindings/Rust/src/service_worker/cache.rs.
bool web_service_worker_request_method_is_get(Request*);
bool web_service_worker_request_url_is_http_or_https(Request*);
void web_service_worker_request_opt_out_of_service_workers_if_needed(Request*);
Fetch::Infrastructure::FetchController* web_service_worker_fetch(HTML::EnvironmentSettingsObject*, Request*, void* fetch);

struct FfiCacheBatchOperation {
    u8 type;
    bool ignore_search;
    bool ignore_method;
    bool ignore_vary;
    Request* request;
    GC::Ptr<ResponseView> response;
};

// Declared in Bindings/Rust/src/service_worker/cache.rs and cache_storage.rs.
void web_service_worker_cache_storage_name_operation(HTML::EnvironmentSettingsObject* settings, u64 request_id, u8 operation, u16 const* cache_name, size_t cache_name_length);
void web_service_worker_cache_storage_match(HTML::EnvironmentSettingsObject* settings, u64 request_id, Request*, bool ignore_search, bool ignore_method, bool ignore_vary, bool has_cache_name, u16 const* cache_name, size_t cache_name_length);
void web_service_worker_cache_query(HTML::EnvironmentSettingsObject* settings, u64 request_id, u64 cache_id, u8 kind, Request*, bool ignore_search, bool ignore_method, bool ignore_vary);
void web_service_worker_cache_batch(HTML::EnvironmentSettingsObject* settings, u64 request_id, u64 cache_id, void* cache_object, FfiCacheBatchOperation const* operations, size_t operation_count);
void web_service_worker_cache_object_was_collected(u64 object_id);

// Defined in Bindings/Rust/src/service_worker/cache.rs.
void web_rust_service_worker_cache_operation_failed(u64 request_id, u8 error);
void web_rust_service_worker_cache_operation_finished_with_boolean(u64 request_id, bool);
void web_rust_service_worker_cache_operation_finished_with_cache(u64 request_id, u64 cache_id, u64 object_id);
void web_rust_service_worker_cache_operation_finished_with_names(u64 request_id, ReadonlySpan<ReadonlySpan<u16>>);
void web_rust_service_worker_cache_operation_finished_with_items(u64 request_id, ReadonlySpan<Request*> requests, ReadonlySpan<GC::Ref<ResponseView>> responses);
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

// Fetches the request, and hands the response to processResponse of the fetch, a cell of the Rust caller, which also
// creates the response's body streams in the realm of the addAll() call. The settings object is that of the principal
// realm of that realm.
Fetch::Infrastructure::FetchController* web_service_worker_fetch(HTML::EnvironmentSettingsObject* settings_object, Request* request, void* fetch)
{
    GC::Ref<GC::Cell> fetch_cell = *static_cast<GC::Cell*>(fetch);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(fetch_cell), [](auto& fetch, GC::Ref<ResponseView> response) {
        web_rust_service_worker_cache_process_response(fetch.ptr(), response.ptr());
    });
    auto create_body_stream = GC::create_function(GC::Heap::the(), GC::captures(fetch_cell), [](auto& fetch) {
        return GC::Ref { *web_rust_service_worker_cache_create_body_stream(fetch.ptr()) };
    });
    return Fetch::Fetching::fetch(*settings_object, *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)), create_body_stream).ptr();
}

// The settings objects that the operations of this thread's agent that wait for the Hub run in.
static auto& settings_objects_of_pending_operations()
{
    static thread_local NeverDestroyed<HashMap<u64, GC::Root<HTML::EnvironmentSettingsObject>>> settings_objects;
    return *settings_objects;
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
    settings_objects_of_pending_operations().clear();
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
        settings->page().client().page_did_release_cache_objects(environment_id, cache_ids);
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

static ErrorOr<CachedRequest> cached_request_from(Request const& request)
{
    // NB: A request that add() or addAll() fetched keeps the URL it was made with, wherever it was redirected to.
    auto description = describe_request(request);
    description.url_list = request.url_list();
    description.redirect_chain = request.redirect_chain();
    return CachedRequest {
        .method = request.method(),
        .url_list = request.url_list(),
        .header_list = request.header_list()->headers(),
        .description = TRY(description_bytes(description)),
    };
}

static ErrorOr<CachedResponse> cached_response_from(ResponseView const& response)
{
    return CachedResponse {
        .description = TRY(description_bytes(describe_response(*response.record()))),
        .body = {},
    };
}

static Utf16String cache_name_from(u16 const* cache_name, size_t length)
{
    if (!cache_name || length == 0)
        return {};
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(cache_name), length });
}

static void queue_failure(HTML::EnvironmentSettingsObject& settings, u64 request_id, CacheStorageError error)
{
    settings_objects_of_pending_operations().set(request_id, GC::make_root(settings));
    HTML::queue_global_task(HTML::Task::Source::DOMManipulation, settings, GC::create_function(GC::Heap::the(), GC::captures(request_id, error), [](auto& request_id, auto& error) {
        cache_storage_operation_finished(request_id, error);
    }));
}

// The Hub holds the caches, and runs the steps of the methods that work on them.
static void perform(HTML::EnvironmentSettingsObject& settings, u64 request_id, CacheStorageRequest request)
{
    settings_objects_of_pending_operations().set(request_id, GC::make_root(settings));
    if (settings.page().client().page_did_request_cache_storage_operation(settings.id, request_id, request) == HubWillReply::Yes)
        return;

    // Without a Hub to hold the caches, there are none to use.
    queue_failure(settings, request_id, CacheStorageError::SecurityError);
}

void web_service_worker_cache_storage_name_operation(HTML::EnvironmentSettingsObject* settings, u64 request_id, u8 operation, u16 const* cache_name, size_t cache_name_length)
{
    perform(*settings, request_id,
        { CacheStorageNameRequest {
            .operation = static_cast<CacheStorageNameOperation>(operation),
            .cache_name = cache_name_from(cache_name, cache_name_length),
        } });
}

void web_service_worker_cache_storage_match(HTML::EnvironmentSettingsObject* settings, u64 request_id, Request* request, bool ignore_search, bool ignore_method, bool ignore_vary, bool has_cache_name, u16 const* cache_name, size_t cache_name_length)
{
    auto cached_request = cached_request_from(*request);
    if (cached_request.is_error())
        return queue_failure(*settings, request_id, CacheStorageError::InvalidStateError);

    perform(*settings, request_id,
        { CacheStorageMatchRequest {
            .request = cached_request.release_value(),
            .options = query_parameters(ignore_search, ignore_method, ignore_vary),
            .cache_name = has_cache_name ? Optional<Utf16String> { cache_name_from(cache_name, cache_name_length) } : Optional<Utf16String> {},
        } });
}

void web_service_worker_cache_query(HTML::EnvironmentSettingsObject* settings, u64 request_id, u64 cache_id, u8 kind, Request* request, bool ignore_search, bool ignore_method, bool ignore_vary)
{
    Optional<CachedRequest> cached_request;
    if (request) {
        auto request_or_error = cached_request_from(*request);
        if (request_or_error.is_error())
            return queue_failure(*settings, request_id, CacheStorageError::InvalidStateError);
        cached_request = request_or_error.release_value();
    }

    perform(*settings, request_id,
        { CacheQueryRequest {
            .cache = cache_id,
            .kind = static_cast<CacheQueryKind>(kind),
            .request = move(cached_request),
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

static void body_of_batch_was_read(HTML::EnvironmentSettingsObject& settings, PendingBatch& batch)
{
    if (batch.failed || --batch.bodies_to_read > 0)
        return;
    perform(settings, batch.request_id, { move(batch.request) });
}

// https://w3c.github.io/ServiceWorker/#batch-cache-operations-algorithm
void web_service_worker_cache_batch(HTML::EnvironmentSettingsObject* settings_pointer, u64 request_id, u64 cache_id, void* cache_object, FfiCacheBatchOperation const* operations, size_t operation_count)
{
    auto& settings = *settings_pointer;
    auto batch = adopt_ref(*new PendingBatch);
    batch->request_id = request_id;
    batch->request.cache = cache_id;
    batch->cache_object = GC::make_root(*static_cast<GC::Cell*>(cache_object));

    // NB: The batch counts as one more body until every operation is described, so that a body that is read at once
    //     does not send the batch early.
    batch->bodies_to_read = 1;
    for (auto const& operation : ReadonlySpan<FfiCacheBatchOperation> { operations, operation_count }) {
        auto response = operation.response;
        auto cached_request = cached_request_from(*operation.request);
        auto cached_response = response ? cached_response_from(*response) : CachedResponse {};
        if (cached_request.is_error() || cached_response.is_error()) {
            batch->failed = true;
            return queue_failure(settings, request_id, CacheStorageError::QuotaExceededError);
        }
        CacheBatchOperationDescriptor descriptor {
            .type = static_cast<CacheBatchOperationType>(operation.type),
            .request = cached_request.release_value(),
            .response = {},
            .options = query_parameters(operation.ignore_search, operation.ignore_method, operation.ignore_vary),
        };
        auto index = batch->request.operations.size();
        if (response)
            descriptor.response = cached_response.release_value();
        batch->request.operations.append(move(descriptor));

        // https://w3c.github.io/ServiceWorker/#cache-put
        // 11.3. Set bodyReadPromise to the result of reading all bytes from reader.
        // NB: The Hub holds the bytes of a cached response's body, so the body is read to its end here. An
        //     opaque filtered response has no body, and the body of its internal response is cached.
        auto body = response ? response->unsafe_response()->body() : nullptr;
        if (!body)
            continue;
        ++batch->bodies_to_read;
        auto process_body = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { settings }, batch, index), [](auto& settings, auto& batch, auto& index, ByteBuffer bytes) {
            batch->request.operations[index].response->body = move(bytes);
            body_of_batch_was_read(*settings, *batch);
        });
        auto process_body_error = GC::create_function(GC::Heap::the(), GC::captures(batch), [](auto& batch, Streams::StreamError) {
            if (exchange(batch->failed, true))
                return;
            settings_objects_of_pending_operations().remove(batch->request_id);
            web_rust_service_worker_cache_operation_failed(batch->request_id, to_underlying(CacheStorageError::TypeError));
        });
        body->fully_read(settings, process_body, process_body_error, GC::Ref { settings });
    }
    body_of_batch_was_read(settings, *batch);
}

void cache_storage_operation_finished(u64 request_id, CacheStorageResult result)
{
    auto settings = settings_objects_of_pending_operations().take(request_id);
    if (!settings.has_value())
        return;
    result.visit(
        [&](CacheStorageError error) { web_rust_service_worker_cache_operation_failed(request_id, to_underlying(error)); },
        [&](bool boolean) { web_rust_service_worker_cache_operation_finished_with_boolean(request_id, boolean); },
        [&](CacheStorageOpenedCache const& opened_cache) {
            auto& objects = cache_objects();
            auto object_id = ++objects.next_object_id;
            objects.live.set(object_id, { (*settings)->id, opened_cache.cache });
            web_rust_service_worker_cache_operation_finished_with_cache(request_id, opened_cache.cache, object_id);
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
            web_rust_service_worker_cache_operation_finished_with_names(request_id, spans.span());
        },
        [&](CacheStorageItems& items) {
            HTML::TemporaryExecutionContext const execution_context { **settings, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
            Vector<Request*> requests;
            GC::RootVector<GC::Ref<ResponseView>> responses;
            for (auto& item : items.items) {
                // Another process of the partition wrote the descriptions. An item whose descriptions cannot be read
                // is left out.
                auto request_description = request_description_from(item.request.description);
                auto response_description = response_description_from(item.response.description);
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
                    response = ResponseView::create(**settings, response_of_type(response_description.value().type, move(internal_response)));
                }
                responses.append(*response);

                // Rust adopts the reference to the request.
                requests.append(&request_from(request_description.release_value()).leak_ref());
            }
            web_rust_service_worker_cache_operation_finished_with_items(request_id, requests.span(), responses.span());
        });
}

}
