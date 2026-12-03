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
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/Fetch/Response.h>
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
Request* web_service_worker_request_of(Fetch::Request*);
JSCompletion web_service_worker_construct_request(JSVM*, void* realm, Fetch::Request*, FlatPtr string, Request** out_request);
bool web_service_worker_request_method_is_get(Request*);
bool web_service_worker_request_url_is_http_or_https(Request*);
bool web_service_worker_request_urls_equal(Request* query, Request* cached, bool ignore_search);
bool web_service_worker_request_header_values_match(Request*, Request* query, ReadonlyBytes name);
Request* web_service_worker_request_clone(Request*);
void web_service_worker_request_opt_out_of_service_workers_if_needed(Request*);
JSObject* web_service_worker_create_request_object(void* realm, Request*);
ResponseView* web_service_worker_response_of(Fetch::Response*);
ResponseView* web_service_worker_response_clone(void* realm, ResponseView*);
bool web_service_worker_response_for_each_vary_header(ResponseView*, void* context, bool (*callback)(void*, ReadonlyBytes field_value));
void* web_service_worker_response_body_stream(ResponseView*);
WebIDL::Promise* web_service_worker_read_all_bytes(Streams::ReadableStreamDefaultReader*);
JSObject* web_service_worker_create_response_object(void* realm, ResponseView*);
Fetch::Infrastructure::FetchController* web_service_worker_fetch(void* realm, Request*, void* fetch);
}

GC::Ref<CacheStorage> CacheStorage::create()
{
    return *web_rust_service_worker_cache_storage_create(JS::HostABI::vm_to_abi(JS::VM::the()));
}

Request* web_service_worker_request_of(Fetch::Request* request_object)
{
    return &request_object->request().leak_ref();
}

// The associated request of the result of invoking the initial value of Request as constructor with the Request object
// or the string as its argument.
JSCompletion web_service_worker_construct_request(JSVM*, void* realm, Fetch::Request* request_object, FlatPtr string, Request** out_request)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    Fetch::RequestInfo request_info = request_object ? Fetch::RequestInfo { GC::Ref { *request_object } } : Fetch::RequestInfo { Utf16String::adopt_raw(string) };
    auto result = Fetch::Request::create_with_settings(HTML::principal_realm_settings_object(js_realm), request_info);
    if (result.is_error())
        return JS::HostABI::throw_completion_to_abi(WebIDL::exception_to_throw_completion(js_realm.vm(), js_realm, result.release_error()).value());
    *out_request = &result.value()->request().leak_ref();
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(JS::js_undefined()));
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

Request* web_service_worker_request_clone(Request* request)
{
    return &request->clone().leak_ref();
}

void web_service_worker_request_opt_out_of_service_workers_if_needed(Request* request)
{
    auto client = Fetch::Fetching::resolve_client(*request);
    if (client && Bindings::service_worker_global_scope_from_global_object(client->global_object()))
        request->set_service_workers_mode(Request::ServiceWorkersMode::None);
}

JSObject* web_service_worker_create_request_object(void* realm, Request* request)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto request_object = Fetch::Request::create(adopt_ref(*request), Fetch::Headers::Guard::Immutable, DOM::AbortSignal::create());
    return JS::HostABI::object_to_abi(Bindings::wrap(Bindings::host_defined_wrapper_world(js_realm), js_realm, request_object).ptr());
}

ResponseView* web_service_worker_response_of(Fetch::Response* response_object)
{
    return response_object->response().ptr();
}

ResponseView* web_service_worker_response_clone(void* realm, ResponseView* response)
{
    return response->clone(*static_cast<JS::Realm*>(realm)).ptr();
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

void* web_service_worker_response_body_stream(ResponseView* response)
{
    auto body = response->body();
    return body ? body->stream().ptr() : nullptr;
}

WebIDL::Promise* web_service_worker_read_all_bytes(Streams::ReadableStreamDefaultReader* reader)
{
    return reader->read_all_bytes_deprecated().ptr();
}

JSObject* web_service_worker_create_response_object(void* realm, ResponseView* response)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto response_object = Fetch::Response::create(*response, Fetch::Headers::Guard::Immutable);
    return JS::HostABI::object_to_abi(Bindings::wrap(Bindings::host_defined_wrapper_world(js_realm), js_realm, response_object).ptr());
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
