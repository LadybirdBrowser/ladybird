/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

// NB: What the steps of the embed element, which libweb_rust runs, ask of C++, see Rust/src/html/embed.rs.

namespace Web::DOM::RustFFI {

void web_html_embed_element_queue_setup_task(Node* node, u64 generation)
{
    auto& embed = as<HTML::HTMLEmbedElement>(*node);
    embed.queue_an_element_task(HTML::Task::Source::Embed, GC::create_function(GC::Heap::the(), GC::captures(embed, generation), [](auto& embed, auto generation) {
        rust_html_embed_element_setup_task(&embed, generation);
    }),
        GC::create_function(GC::Heap::the(), GC::captures(embed, generation), [](auto& embed, auto generation) {
            rust_html_embed_element_setup_task_discarded(&embed, generation);
        }));
}

void web_html_embed_element_queue_rendering_change_task(Node* node)
{
    auto& embed = as<HTML::HTMLEmbedElement>(*node);
    embed.queue_an_element_task(HTML::Task::Source::Embed, GC::create_function(GC::Heap::the(), GC::captures(embed), [](auto& embed) {
        rust_html_embed_element_rendering_change_task(&embed);
    }));
}

void* web_html_embed_element_fetch(Node* node, void const* raw_url, u64 generation)
{
    auto& embed = as<HTML::HTMLEmbedElement>(*node);
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
    // 3. Let request be a new request whose URL is url, client is element's node document's relevant settings object,
    //    destination is "embed", credentials mode is "include", mode is "navigate", initiator type is "embed", and
    //    whose use-URL-credentials flag is set.
    using Request = Fetch::Infrastructure::Request;
    auto request = Request::create();
    request->set_url(move(url));
    request->set_client(embed.document().relevant_settings_object().address());
    request->set_destination(Request::Destination::Embed);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_mode(Request::Mode::Navigate);
    request->set_initiator_type(Request::InitiatorType::Embed);
    request->set_use_url_credentials(true);

    Fetch::Infrastructure::FetchAlgorithms::Input algorithms { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    algorithms.process_response = GC::create_function(GC::Heap::the(), GC::captures(embed, generation), [](auto& embed, auto generation, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        Optional<URL::FFI::RustUrl> url;
        if (response->url().has_value())
            url = response->url()->to_rust();
        String content_type;
        if (auto type = Fetch::Infrastructure::extract_mime_type(response->header_list()); type.has_value())
            content_type = type->serialized();
        EmbedResponse embed_response {
            .response = response.ptr(),
            .is_network_error = response->is_network_error(),
            .has_body = response->body() != nullptr,
            .url = url.has_value() ? &url.value() : nullptr,
            .content_type = content_type.bytes(),
        };
        rust_html_embed_element_process_response(&embed, generation, &embed_response);
    });
    auto fetch_controller = Fetch::Fetching::fetch(HTML::relevant_settings_object(embed), request, Fetch::Infrastructure::FetchAlgorithms::create(move(algorithms)));
    fetch_controller->set_stop_steps(GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { embed }, generation), [](auto& weak_embed, auto generation) {
        if (auto embed = weak_embed.ptr())
            rust_html_embed_element_fetch_stopped(embed.ptr(), generation);
    }));
    return fetch_controller.ptr();
}

void web_html_embed_element_abort_fetch(Node* embed, void* fetch_controller)
{
    static_cast<Fetch::Infrastructure::FetchController*>(fetch_controller)->abort(HTML::relevant_settings_object(*embed));
}

bool web_html_embed_element_cross_origin_resource_policy_allows(Node* embed, void* raw_response)
{
    auto& document = embed->document();
    auto& response = *static_cast<Fetch::Infrastructure::ResponseView*>(raw_response);
    return Fetch::Fetching::cross_origin_resource_policy_check(document.origin(), document.policy_container()->embedder_policy, *response.record()) != Fetch::Infrastructure::RequestOrResponseBlocking::Blocked;
}

void* web_html_embed_element_create_image_request(Node* embed, void* raw_response)
{
    auto& document = embed->document();
    auto& response = *static_cast<Fetch::Infrastructure::ResponseView*>(raw_response);
    return HTML::SharedResourceRequest::create_from_image_response_body(document, *response.url(), *response.body(), !document.origin().is_same_origin(response.url()->origin()), {}).ptr();
}

void web_html_embed_element_observe_image_request(Node* node, void* image_request, u64 generation)
{
    auto& embed = as<HTML::HTMLEmbedElement>(*node);
    auto steps_for = [&](bool loaded) {
        return GC::create_function(GC::Heap::the(), GC::captures(embed, generation, loaded), [](auto& embed, auto generation, auto loaded) {
            rust_html_embed_element_image_request_ended(&embed, generation, loaded);
        });
    };
    static_cast<HTML::SharedResourceRequest*>(image_request)->add_callbacks(steps_for(true), steps_for(false), steps_for(false));
}

void web_html_embed_element_end_image_request(void* image_request)
{
    static_cast<HTML::SharedResourceRequest*>(image_request)->response_body_fetch_was_stopped();
}

void web_html_embed_element_retarget_document_observer(Node* embed, void* observer)
{
    static_cast<DocumentObserver*>(observer)->retarget_for_adoption(embed->document());
}

void web_html_embed_element_update_layout(Node* embed)
{
    embed->document().update_layout(UpdateLayoutReason::HTMLEmbedElement);
}

void web_html_embed_element_representation_changed(Node* embed)
{
    CSS::record_element_replaced_content_input(as<Element>(*embed));
    // NB: The parent is a shadow root for an embed at the top of a shadow tree, so it's not always an element.
    if (auto parent = embed->parent())
        parent->set_needs_layout_tree_update(true, SetNeedsLayoutTreeUpdateReason::HTMLEmbedElementRepresentationChanged);
}

}
