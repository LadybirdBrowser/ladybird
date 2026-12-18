/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

extern "C" {

// Defined in Bindings/Rust/src/html/exports.rs.
void web_rust_event_source_process_response(void* event_source, Fetch::Infrastructure::ResponseView*);
void web_rust_event_source_process_response_end_of_body(void* event_source, Fetch::Infrastructure::ResponseView*);

// Called by Bindings/Rust/src/html/event_source.rs.
Fetch::Infrastructure::FetchController* web_html_event_source_fetch(EnvironmentSettingsObject&, Fetch::Infrastructure::Request*, void* event_source);
}

// https://html.spec.whatwg.org/multipage/server-sent-events.html#dom-eventsource
Fetch::Infrastructure::FetchController* web_html_event_source_fetch(EnvironmentSettingsObject& settings_object, Fetch::Infrastructure::Request* request, void* event_source)
{
    GC::Ref<GC::Cell> event_source_cell = *static_cast<GC::Cell*>(event_source);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response_end_of_body = GC::create_function(GC::Heap::the(), GC::captures(event_source_cell), [](auto& event_source, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        web_rust_event_source_process_response_end_of_body(event_source.ptr(), response.ptr());
    });
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(event_source_cell), [](auto& event_source, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        web_rust_event_source_process_response(event_source.ptr(), response->unsafe_response().ptr());
    });

    return Fetch::Fetching::fetch(settings_object, *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

}
