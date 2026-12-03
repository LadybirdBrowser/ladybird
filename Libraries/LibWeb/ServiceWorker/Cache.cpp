/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>

// The requests, responses and fetches that the Cache and CacheStorage objects in Bindings/Rust/src/service_worker/
// work with, which are C++ objects.

namespace Web::ServiceWorker {

using Fetch::Infrastructure::Request;
using Fetch::Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/service_worker/cache_storage.rs.
CacheStorage* web_rust_service_worker_cache_storage_create(JSVM*);

// Defined in Bindings/Rust/src/service_worker/cache.rs.
void web_rust_service_worker_cache_process_response(JSVM*, void* fetch, ResponseView*);

// Declared in Bindings/Rust/src/service_worker/cache.rs.
bool web_service_worker_request_method_is_get(Request*);
bool web_service_worker_request_url_is_http_or_https(Request*);
bool web_service_worker_request_urls_equal(Request* query, Request* cached, bool ignore_search);
bool web_service_worker_request_header_values_match(Request*, Request* query, ReadonlyBytes name);
void web_service_worker_request_opt_out_of_service_workers_if_needed(Request*);
bool web_service_worker_response_for_each_vary_header(ResponseView*, void* context, bool (*callback)(void*, ReadonlyBytes field_value));
WebIDL::Promise* web_service_worker_read_all_bytes(Streams::ReadableStreamDefaultReader*);
Fetch::Infrastructure::FetchController* web_service_worker_fetch(void* realm, Request*, void* fetch);
}

GC::Ref<CacheStorage> CacheStorage::create()
{
    return *web_rust_service_worker_cache_storage_create(JS::HostABI::vm_to_abi(JS::VM::the()));
}

bool web_service_worker_request_method_is_get(Request* request)
{
    return request->method() == "GET"sv;
}

bool web_service_worker_request_url_is_http_or_https(Request* request)
{
    return request->url().scheme().is_one_of("http"sv, "https"sv);
}

bool web_service_worker_request_urls_equal(Request* query, Request* cached, bool ignore_search)
{
    auto query_url = query->url();
    auto cached_url = cached->url();
    if (ignore_search) {
        cached_url.set_query(""sv);
        query_url.set_query(""sv);
    }
    return query_url.equals(cached_url, URL::ExcludeFragment::Yes);
}

bool web_service_worker_request_header_values_match(Request* request, Request* query, ReadonlyBytes name)
{
    return request->header_list()->get(StringView { name }) == query->header_list()->get(StringView { name });
}

void web_service_worker_request_opt_out_of_service_workers_if_needed(Request* request)
{
    auto client = Fetch::Fetching::resolve_client(*request);
    if (client && Bindings::service_worker_global_scope_from_global_object(client->global_object()))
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

WebIDL::Promise* web_service_worker_read_all_bytes(Streams::ReadableStreamDefaultReader* reader)
{
    return reader->read_all_bytes_deprecated().ptr();
}

// Fetches the request, and hands the response to processResponse of the fetch, a cell of the Rust caller.
Fetch::Infrastructure::FetchController* web_service_worker_fetch(void* realm, Request* request, void* fetch)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    GC::Ref<GC::Cell> fetch_cell = *static_cast<GC::Cell*>(fetch);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(fetch_cell), [](auto& fetch, GC::Ref<ResponseView> response) {
        web_rust_service_worker_cache_process_response(JS::HostABI::vm_to_abi(JS::VM::the()), fetch.ptr(), response.ptr());
    });
    return Fetch::Fetching::fetch(js_realm, *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

}
