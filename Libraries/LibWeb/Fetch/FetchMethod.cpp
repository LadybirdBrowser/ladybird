/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Fetch {

extern "C" {
// Called by Bindings/Rust/src/fetch/fetch_method.rs.
Infrastructure::FetchController* web_fetch_fetch_for_fetch_method(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request* request, Infrastructure::Body* body, GC::Cell* fetch_call);
void web_fetch_give_request_origin_of_wrapper_world(Infrastructure::Request&, URL::FFI::FfiOrigin const& world_origin);

// Defined in Bindings/Rust/src/fetch/fetch_method.rs.
void web_rust_fetch_method_process_response(GC::Cell& fetch_call, Infrastructure::ResponseView&);
Streams::ReadableStream* web_rust_fetch_method_create_body_stream(GC::Cell& fetch_call);
void web_rust_fetch_method_did_end_fetch(GC::Cell& fetch_call);
void web_rust_fetch_method_did_read_body_to_end(GC::Cell& fetch_call);
}

// AD-HOC: See WrapperWorld::origin() in Bindings/Rust/src/bindings/wrapper_world.rs.
void web_fetch_give_request_origin_of_wrapper_world(Infrastructure::Request& request, URL::FFI::FfiOrigin const& ffi_world_origin)
{
    auto world_origin = URL::RustIntegration::origin_from_ffi(ffi_world_origin);
    if (request.origin().has<Infrastructure::Request::Origin>() && request.url().origin().is_same_origin(world_origin))
        request.set_origin(move(world_origin));
}

// https://fetch.spec.whatwg.org/#dom-global-fetch
// NB: Steps 5 and 6, and step 12, which calls fetch given request and processResponse. The Rust bindings run the other
//     steps, and processResponse, given the state of the fetch() call, which also creates the response's body streams
//     in its relevant realm. The settings object is that of the principal realm of that realm. The request is the one
//     the Rust bindings built from requestObject's request, and the body is requestObject's body, with its stream.
Infrastructure::FetchController* web_fetch_fetch_for_fetch_method(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request* request_pointer, Infrastructure::Body* body, GC::Cell* fetch_call)
{
    NonnullRefPtr request = *request_pointer;

    // 5. Let globalObject be request’s client’s global object.
    auto& global_object = Fetching::resolve_client(request)->global_object_impl();

    // 6. If globalObject is a ServiceWorkerGlobalScope object, then set request’s service-workers mode to "none".
    if (is<ServiceWorker::ServiceWorkerGlobalScope>(global_object))
        request->set_service_workers_mode(Infrastructure::Request::ServiceWorkersMode::None);

    // 12. Set controller to the result of calling fetch given request and processResponse given response being these
    //     steps:
    auto process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *fetch_call }), [](auto& fetch_call, GC::Ref<Infrastructure::ResponseView> response) {
        web_rust_fetch_method_process_response(*fetch_call, *response);
    });
    Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = process_response;
    // NB: The fetch() call lets go of its signal once its fetch has ended. A fetch that takes the response of a service
    //     worker can end before its body does.
    fetch_algorithms_input.process_response_end_of_body = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *fetch_call }), [](auto& fetch_call, GC::Ref<Infrastructure::ResponseView>) {
        web_rust_fetch_method_did_read_body_to_end(*fetch_call);
    });
    // AD-HOC: Request holds its body's source and length, and requestObject its stream, which fetching reads. Its
    //         reader is acquired here, not when fetching reads the stream, so that script cannot lock the stream first.
    if (body)
        fetch_algorithms_input.request_body_reader = Infrastructure::FetchAlgorithms::RequestBodyReader { *body, MUST(body->stream()->get_a_reader()) };
    auto create_body_stream = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *fetch_call }), [](auto& fetch_call) {
        return GC::Ref { *web_rust_fetch_method_create_body_stream(*fetch_call) };
    });
    auto controller = Fetching::fetch(settings_object, request, Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)), create_body_stream);
    controller->set_fetch_ended_steps(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *fetch_call }), [](auto& fetch_call) {
        web_rust_fetch_method_did_end_fetch(*fetch_call);
    }));
    return controller.ptr();
}

}
