/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/HTML/PotentialCORSRequest.h>
#include <LibGC/Heap.h>
#include <LibURL/Parser.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track.rs.
void web_rust_html_track_element_process_response(void* track, u64 src_generation, bool succeeded, u8 const* body, size_t length);

// Declared in Bindings/Rust/src/html/text_track.rs.
void* web_html_track_element_fetch(HTMLTrackElement&, void* track, FlatPtr url, u64 src_generation);
void web_html_track_element_abort_fetch(HTMLTrackElement&, void* fetch_controller);
void web_html_track_element_queue_task(HTMLTrackElement&, u8 task_source, GC::Cell*, void (*steps)(void*));
}

// https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
void* web_html_track_element_fetch(HTMLTrackElement& element, void* raw_track, FlatPtr url, u64 src_generation)
{
    GC::Ref track = *static_cast<TextTrack*>(raw_track);

    // 8. ⌛ If the track element's parent is a media element, then let corsAttributeState be the state of the
    //    parent media element's crossorigin content attribute. Otherwise, let corsAttributeState be No CORS.
    auto cors_attribute_state = CORSSettingAttribute::NoCORS;
    if (auto* media_element = as_if<HTMLMediaElement>(element.parent()))
        cors_attribute_state = media_cors_setting(*media_element);

    // 1. Let request be the result of creating a potential-CORS request given URL, "track", and corsAttributeState,
    // and with the same-origin fallback flag set.
    auto url_string = Utf16String::from_raw(url);
    auto parsed_url = URL::Parser::basic_parse(url_string.utf16_view());
    VERIFY(parsed_url.has_value());
    auto request = create_potential_CORS_request(parsed_url.release_value(), Fetch::Infrastructure::Request::Destination::Track, cors_attribute_state, SameOriginFallbackFlag::Yes);

    // 2. Set request's client to the track element's node document's relevant settings object.
    request->set_client(element.document().relevant_settings_object().address());

    // 3. Set request's initiator type to "track".
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Track);

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(track, src_generation), [](auto& track, auto& src_generation, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto failed = !response->url().has_value() || body_bytes.template has<Empty>() || body_bytes.template has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>() || !Fetch::Infrastructure::is_ok_status(response->status()) || response->is_network_error();
        ReadonlyBytes body = failed ? ReadonlyBytes {} : body_bytes.template get<Core::ImmutableBytes>().bytes();
        web_rust_html_track_element_process_response(track.ptr(), src_generation, !failed, body.data(), body.size());
    });

    // 4. Fetch request.
    return Fetch::Fetching::fetch(HTML::relevant_settings_object(element), request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

void web_html_track_element_abort_fetch(HTMLTrackElement& element, void* fetch_controller)
{
    static_cast<Fetch::Infrastructure::FetchController*>(fetch_controller)->abort(HTML::relevant_settings_object(element));
}

void web_html_track_element_queue_task(HTMLTrackElement& element, u8 task_source, GC::Cell* cell, void (*steps)(void*))
{
    element.queue_an_element_task(static_cast<Task::Source>(task_source), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

}
