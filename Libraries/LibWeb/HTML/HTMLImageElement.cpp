/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/HTML/CORSSettingAttribute.h>

namespace Web::HTML {

extern "C" {
void web_html_image_element_when_fully_active(DOM::DocumentObserver&, GC::Cell*, void (*steps)(void*));
void web_html_image_element_queue_microtask(HTMLImageElement&, GC::Cell*, void (*steps)(void*));
void web_html_image_element_queue_task(DOM::Document*, GC::Cell*, void (*steps)(void*));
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

void* web_html_image_element_create_document_observer(Node* image)
{
    return DocumentObserver::create(image->document()).ptr();
}

void web_html_image_element_listen_for_image_document_click(Node* image)
{
    auto callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*image), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *image }), [](auto& image, Event* event) {
        if (!event)
            return;
        rust_html_image_document_was_clicked(image.ptr(), event);
    }));
    image->add_event_listener(UIEvents::EventNames::click, callback, {});
}

}
