/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Hex.h>
#include <LibFetch/HTML/PotentialCORSRequest.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::HTML {

extern "C" {
void web_html_image_element_when_fully_active(DOM::DocumentObserver&, GC::Cell*, void (*steps)(void*));
void web_html_image_element_queue_microtask(HTMLImageElement&, GC::Cell*, void (*steps)(void*));
void web_html_image_element_queue_task(DOM::Document*, GC::Cell*, void (*steps)(void*));
void web_html_image_element_fetch(HTMLImageElement&, SharedResourceRequest&, FlatPtr selected_source, u8 flags, bool for_environment);
GC::Function<void()>* web_html_image_element_create_deferred_fetch(HTMLImageElement&, SharedResourceRequest&, FlatPtr selected_source, u8 flags);
}

static void queue_image_task(GC::Ptr<DOM::Document const> document, GC::Ref<GC::Function<void()>> steps)
{
    if (document && !document->is_fully_active() && !document->is_decoded_svg())
        document = nullptr;
    main_thread_event_loop().task_queue().add(Task::create(Task::Source::DOMManipulation, document, steps, Task::Priority::Normal, steps));
}

static GC::Ref<GC::Function<void()>> steps_with_cell(GC::Cell& cell, void (*steps)(void*))
{
    return GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    });
}

// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
Utf16String image_current_src(HTMLImageElement const& image)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_image_current_src(&image));
}

GC::Ptr<SharedResourceRequest> image_current_shared_resource_request(HTMLImageElement const& image)
{
    return static_cast<SharedResourceRequest*>(DOM::RustFFI::rust_html_image_current_shared_resource_request(&image));
}

static CORSSettingAttribute cors_setting_of(HTMLImageElement const& image)
{
    return static_cast<CORSSettingAttribute>(DOM::RustFFI::rust_html_image_cors_setting(&image));
}

static ReferrerPolicy::ReferrerPolicy referrer_policy_of(HTMLImageElement const& image)
{
    return ReferrerPolicy::from_string(image.attribute(HTML::AttributeNames::referrerpolicy).value_or({})).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString);
}

ResourceRequestSettings image_request_settings(HTMLImageElement const& image)
{
    return {
        .cors_setting = cors_setting_of(image),
        .referrer_policy = referrer_policy_of(image),
        .uses_srcset_or_picture = DOM::RustFFI::rust_html_image_uses_srcset_or_picture(&image),
    };
}

void repaint_images_associated_with_area(HTMLElement const& area)
{
    // NB: A document with no layout node arena has no boxes to mark.
    auto& document = area.document();
    auto* arena = document.layout_node_arena_if_created();
    if (!arena)
        return;
    switch (DOM::RustFFI::rust_html_mark_boxes_of_images_associated_with_area(&area, arena->host())) {
    case DOM::RustFFI::AREA_IMAGES_NONE:
        return;
    case DOM::RustFFI::AREA_IMAGES_REPAINT_DOCUMENT:
        Painting::request_document_repaint(document, InvalidateDisplayList::No);
        return;
    case DOM::RustFFI::AREA_IMAGES_RECORD_DISPLAY_LIST:
        Painting::request_document_repaint(document, InvalidateDisplayList::PaintCommandsAndHitTestList);
        return;
    }
    VERIFY_NOT_REACHED();
}

void web_html_image_element_when_fully_active(DOM::DocumentObserver& document_observer, GC::Cell* cell, void (*steps)(void*))
{
    document_observer.set_document_became_active(steps_with_cell(*cell, steps));
}

void web_html_image_element_queue_microtask(HTMLImageElement& image, GC::Cell* cell, void (*steps)(void*))
{
    queue_a_microtask(&image.document(), steps_with_cell(*cell, steps));
}

void web_html_image_element_queue_task(DOM::Document* document, GC::Cell* cell, void (*steps)(void*))
{
    queue_image_task(document, steps_with_cell(*cell, steps));
}

// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
// https://html.spec.whatwg.org/multipage/images.html#img-environment-changes
static NonnullRefPtr<Fetch::Infrastructure::Request> create_image_fetch_request(HTMLImageElement const& image, Utf16String const& selected_source, u8 flags, bool for_environment)
{
    // AD-HOC: create_potential_CORS_request expects a url, but the following step passes a URL string.
    auto url_record = image.document().encoding_parse_url(selected_source);
    VERIFY(url_record.has_value());

    // Let request be the result of creating a potential-CORS request given urlString, "image", and the current state of
    // element's crossorigin content attribute.
    auto request = create_potential_CORS_request(*url_record, Fetch::Infrastructure::Request::Destination::Image, cors_setting_of(image));

    // Set request's client to element's node document's relevant settings object.
    request->set_client(image.document().relevant_settings_object().address());

    // Set request's initiator type to "img".
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::IMG);

    // If element uses srcset or picture, set request's initiator to "imageset".
    if (flags & DOM::RustFFI::IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET)
        request->set_initiator(Fetch::Infrastructure::Request::Initiator::ImageSet);

    // Set request's referrer policy to the current state of element's referrerpolicy attribute.
    request->set_referrer_policy(referrer_policy_of(image));

    // Set request's priority to the current state of element's fetchpriority attribute.
    // FIXME: "React to changes in the environment" does not set the priority yet.
    if (!for_environment)
        request->set_priority(Fetch::Infrastructure::request_priority_from_string(image.attribute(HTML::AttributeNames::fetchpriority).value_or({})).value_or(Fetch::Infrastructure::Request::Priority::Auto));
    return request;
}

void web_html_image_element_fetch(HTMLImageElement& image, SharedResourceRequest& shared_resource_request, FlatPtr selected_source, u8 flags, bool for_environment)
{
    if (shared_resource_request.needs_fetching())
        shared_resource_request.fetch_resource(create_image_fetch_request(image, Utf16String::from_raw(selected_source), flags, for_environment));
}

GC::Function<void()>* web_html_image_element_create_deferred_fetch(HTMLImageElement& image, SharedResourceRequest& shared_resource_request, FlatPtr selected_source, u8 flags)
{
    auto request = create_image_fetch_request(image, Utf16String::from_raw(selected_source), flags, false);
    return GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { shared_resource_request }, request), [](auto& shared_resource_request, auto& request) {
        if (shared_resource_request->needs_fetching())
            shared_resource_request->fetch_resource(request);
    }).ptr();
}

size_t run_image_request_step(DOM::Node* node, DOM::RustFFI::ImageRequestStep step, void* cell, size_t string, double number, DOM::Node* document)
{
    using enum DOM::RustFFI::ImageRequestStep;
    auto url = [&] { return Utf16String::from_raw(string); };
    // NB: The element of an image the style of a box asks for may be any element.
    if (step == ProcessAnImageThatFinishedLoading) {
        // https://w3c.github.io/paint-timing/#sec-modifications-dom
        // When an Element element's associated image request has become completely available, run the algorithm to
        // process an image that finished loading passing in element and its associated image request as inputs.
        web_rust_paint_timing_process_an_image_that_finished_loading(as<DOM::Element>(*node), url().into_raw(), static_cast<DecodedImageData*>(cell), false, 0, 0);
        return 0;
    }
    auto& image = as<HTMLImageElement>(*node);
    auto* shared_resource_request = static_cast<SharedResourceRequest*>(cell);
    switch (step) {
    case SharedResourceRequestForUrl:
        if (auto parsed_url = DOMURL::parse(url()); parsed_url.has_value())
            return bit_cast<FlatPtr>(SharedResourceRequest::get_or_create(image.document(), parsed_url.release_value(), static_cast<CORSSettingAttribute>(static_cast<u8>(number))).ptr());
        return 0;
    case RemoveCallbacks:
        shared_resource_request->remove_callbacks(static_cast<u64>(number));
        return 0;
    case AvailableImagesOfDocument:
        return bit_cast<FlatPtr>(&as<DOM::Document>(*document).list_of_available_images());
    case OriginOfDocument: {
        // NB: Two origins serialize the same exactly where they are same origin, but for opaque origins, which are told
        //     apart by their nonce.
        auto const& origin = as<DOM::Document>(*document).origin();
        if (origin.is_opaque())
            return Utf16String::formatted("null {}", encode_hex(origin.opaque_data().nonce.span())).into_raw();
        return Utf16String::from_utf8(origin.serialize()).into_raw();
    }
    case PruneImageResourceCaches:
        as<DOM::Document>(*document).prune_image_resource_caches();
        return 0;
    case RecordReplacedContentInput:
        CSS::record_element_replaced_content_input(image);
        return 0;
    case ImageDataChanged: {
        Painting::push_replaced_image_paint_facts(image);
        // What the new data changes of the image's box, the render state finds as it applies the mark: the data may arrive
        // in a task beside a frame in flight, which holds the boxes.
        Layout::RustFFI::FfiBoxMarks marks {};
        marks.image_data_changed = true;
        image.mark_box(marks);
        return 0;
    }
    case RestartTheAnimation:
        // https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
        static_cast<DecodedImageData*>(cell)->restart_animation();
        return 0;
    case SharedResourceRequestIsTheDocumentsForItsKey: {
        auto request_for_key = as<DOM::Document>(*document).shared_resource_requests().get(shared_resource_request->key());
        return shared_resource_request->can_be_shared() && request_for_key.has_value() && request_for_key.value().ptr() == shared_resource_request;
    }
    case ProcessAnImageThatFinishedLoading:
        break;
    }
    VERIFY_NOT_REACHED();
}

double run_image_step(DOM::Node* node, DOM::RustFFI::ImageStep step, size_t string, double const* auto_width)
{
    switch (step) {
    case DOM::RustFFI::ImageStep::SourceSizeInPixels: {
        // https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute
        auto& document = node->document();
        CSS::Parser::Parser css_parser { CSS::Parser::ParsingParams { document } };
        return css_parser.source_size_in_pixels(Utf16String::from_raw(string), auto_width);
    }
    case DOM::RustFFI::ImageStep::MediaMatchesTheEnvironment:
        return CSS::RustMediaList::parse(Utf16String::from_raw(string)).evaluate(node->document());
    case DOM::RustFFI::ImageStep::RepublishPresentationalHints:
        CSS::republish_presentational_hints(as<DOM::Element>(*node));
        return 0;
    case DOM::RustFFI::ImageStep::DevicePixelRatio:
        // https://html.spec.whatwg.org/multipage/images.html#select-an-image-source-from-a-source-set
        // 5. Let devicePixelRatio be 1.0.
        // 6. If document is fully active, then set devicePixelRatio to the result of determining the device pixel ratio
        //    for document.
        if (auto window = node->document().window(); window && node->document().is_fully_active())
            return window->device_pixel_ratio();
        return 1.0;
    case DOM::RustFFI::ImageStep::RequestDocumentRepaint:
        Painting::request_document_repaint(as<DOM::Document>(*node), InvalidateDisplayList::PaintCommands);
        return 0;
    }
    VERIFY_NOT_REACHED();
}

}

namespace Web::DOM::RustFFI {

void* web_html_image_element_observe_document_activity(Node* image)
{
    auto observer = DocumentObserver::create(image->document());
    observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *image }), [](auto& image) {
        rust_html_image_document_became_inactive(image.ptr());
    }));
    return observer.ptr();
}

void web_html_image_element_listen_for_image_document_click(Node* image)
{
    auto callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*image), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *image }), [](auto& image, Event* event) {
        if (!event)
            return;
        if (auto mouse = UIEvents::mouse_event_attributes(*event); mouse.has_value())
            rust_html_image_toggle_image_document_zoom(image.ptr(), mouse->offset_x, mouse->offset_y);
    }));
    image->add_event_listener(UIEvents::EventNames::click, callback, {});
}

}
