/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

// NB: What the steps of the object element, which libweb_rust runs, ask of C++, see Rust/src/html/object.rs.

namespace Web::DOM::RustFFI {

void web_html_object_element_queue_representation_task(Node* node, u64 task_number)
{
    auto& object = as<HTML::HTMLObjectElement>(*node);
    object.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(object, task_number), [](auto& object, auto task_number) {
        rust_html_object_element_representation_task(&object, task_number);
    }),
        GC::create_function(GC::Heap::the(), GC::captures(object, task_number), [](auto& object, auto task_number) {
            rust_html_object_element_representation_task_discarded(&object, task_number);
        }));
}

void web_html_object_element_queue_load_event_task(Node* node)
{
    auto& object = as<HTML::HTMLObjectElement>(*node);
    object.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(object), [](auto& object) {
        rust_html_object_element_load_event_task(&object);
    }));
}

static void resource_did_load(HTML::HTMLObjectElement& object, u64 fetch_id, Fetch::Infrastructure::ResponseView const& response, ReadonlyBytes data)
{
    Optional<URL::FFI::RustUrl> url;
    if (response.url().has_value())
        url = response.url()->to_rust();
    String content_type;
    if (auto type = Fetch::Infrastructure::extract_mime_type(response.header_list()); type.has_value())
        content_type = type->serialized();
    rust_html_object_element_resource_did_load(&object, fetch_id, url.has_value() ? &url.value() : nullptr, content_type.bytes(), data);
}

void web_html_object_element_fetch(Node* node, void const* raw_url, u64 fetch_id)
{
    auto& object = as<HTML::HTMLObjectElement>(*node);
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:queue-an-element-task
    // 4. Let request be a new request whose URL is url, client is the element's node document's relevant settings
    //    object, destination is "object", credentials mode is "include", mode is "navigate", initiator type is
    //    "object", and whose use-URL-credentials flag is set.
    using Request = Fetch::Infrastructure::Request;
    auto request = Request::create();
    request->set_url(move(url));
    request->set_client(object.document().relevant_settings_object().address());
    request->set_destination(Request::Destination::Object);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_mode(Request::Mode::Navigate);
    request->set_initiator_type(Request::InitiatorType::Object);
    request->set_use_url_credentials(true);

    Fetch::Infrastructure::FetchAlgorithms::Input algorithms { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    algorithms.process_response = GC::create_function(GC::Heap::the(), GC::captures(object, fetch_id), [](auto& object, auto fetch_id, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        if (response->is_network_error()) {
            rust_html_object_element_resource_did_fail(&object, fetch_id);
            return;
        }

        if (!Fetch::Infrastructure::is_ok_status(response->status())) {
            // NB: Fetch only reports the response's timing once its body has been fully read, so read it without
            //     holding back the failure.
            if (auto body = response->body()) {
                auto ignore_chunk = GC::create_function(GC::Heap::the(), [](ByteBuffer) { });
                auto ignore_end_of_body = GC::create_function(GC::Heap::the(), [] { });
                auto ignore_body_error = GC::create_function(GC::Heap::the(), [](Streams::StreamError) { });
                (void)body->incrementally_read(HTML::relevant_settings_object(object), ignore_chunk, ignore_end_of_body, ignore_body_error, GC::Ref { object.document().relevant_settings_object() });
            }
            rust_html_object_element_resource_did_fail(&object, fetch_id);
            return;
        }

        if (response->type() == Fetch::Infrastructure::Response::Type::Opaque || response->type() == Fetch::Infrastructure::Response::Type::OpaqueRedirect)
            response = response->unsafe_response();

        auto on_data_read = GC::create_function(GC::Heap::the(), GC::captures(object, response, fetch_id), [](auto& object, auto& response, auto fetch_id, ByteBuffer data) {
            resource_did_load(object, fetch_id, response, data);
        });
        auto on_error = GC::create_function(GC::Heap::the(), GC::captures(object, fetch_id), [](auto& object, auto fetch_id, Streams::StreamError) {
            rust_html_object_element_resource_did_fail(&object, fetch_id);
        });

        // NB: A response without a body, such as a 204, has nothing to read: Its data is empty.
        if (!response->body()) {
            resource_did_load(object, fetch_id, response, {});
            return;
        }
        response->body()->fully_read(HTML::relevant_settings_object(object), on_data_read, on_error, GC::Ref { object.document().relevant_settings_object() });
    });
    auto fetch_controller = Fetch::Fetching::fetch(HTML::relevant_settings_object(object), request, Fetch::Infrastructure::FetchAlgorithms::create(move(algorithms)));
    fetch_controller->set_stop_steps(GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { object }, fetch_id), [](auto& weak_object, auto fetch_id) {
        if (auto object = weak_object.ptr())
            rust_html_object_element_fetch_stopped(object.ptr(), fetch_id);
    }));
}

void web_html_object_element_fetch_image(Node* node, void* raw_image_request)
{
    auto& object = as<HTML::HTMLObjectElement>(*node);
    CSS::record_element_replaced_content_input(object);

    auto& image_request = *static_cast<HTML::SharedResourceRequest*>(raw_image_request);
    auto steps_for = [&](ImageElementFetchEnd fetch_end) {
        return GC::create_function(GC::Heap::the(), GC::captures(object, fetch_end), [](auto& object, auto fetch_end) {
            rust_html_object_element_image_fetch_ended(&object, fetch_end);
        });
    };
    image_request.add_callbacks(steps_for(ImageElementFetchEnd::Loaded), steps_for(ImageElementFetchEnd::Failed), steps_for(ImageElementFetchEnd::Stopped));

    if (image_request.needs_fetching()) {
        auto request = HTML::create_potential_CORS_request(image_request.url(), Fetch::Infrastructure::Request::Destination::Image, HTML::CORSSettingAttribute::NoCORS);
        request->set_client(object.document().relevant_settings_object().address());

        // https://w3c.github.io/ServiceWorker/#handle-fetch
        // 8. If request's destination is either "embed" or "object", then:
        //    1. Return null.
        // NB: This request stands in for the element's own request, whose destination is "object", so no service
        //     worker handles it either.
        request->set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::None);
        image_request.fetch_resource(request);
    }
}

void web_html_object_element_representation_changed(Node* object)
{
    CSS::record_element_replaced_content_input(as<Element>(*object));
    // NB: The parent is a shadow root for an object at the top of a shadow tree, so it's not always an element.
    if (auto parent = object->parent())
        parent->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::HTMLObjectElementUpdateLayoutAndChildObjects);
}

}
