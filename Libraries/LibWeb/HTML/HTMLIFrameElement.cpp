/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/Invalidation/EmbeddedContentInvalidator.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/ResourceTiming/PerformanceResourceTiming.h>

namespace Web::HTML {

bool iframe_fullscreen_flag(HTMLIFrameElement const& iframe)
{
    return DOM::RustFFI::rust_html_iframe_element_fullscreen_flag(&iframe);
}

void clear_pending_resource_timing_start_time(HTMLIFrameElement& iframe, Utf16String const& navigation_id)
{
    DOM::RustFFI::rust_html_iframe_element_clear_pending_resource_timing_start_time(&iframe, navigation_id.raw_identity());
}

ReferrerPolicy::ReferrerPolicy determine_iframe_element_referrer_policy(GC::Ptr<DOM::Element> embedder)
{
    // 1. If embedder is an iframe element, then return embedder's referrerpolicy attribute's state's corresponding
    //    keyword.
    if (auto* iframe = as_if<HTMLIFrameElement>(embedder.ptr())) {
        return ReferrerPolicy::from_string(iframe->get_attribute_ns({}, HTML::AttributeNames::referrerpolicy).value_or({})).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString);
    }

    // 2. Return the empty string.
    return ReferrerPolicy::ReferrerPolicy::EmptyString;
}

}

// NB: What the steps of the iframe element, which libweb_rust runs, ask of C++, see Rust/src/html/iframe.rs.
namespace Web::DOM::RustFFI {

static HighResolutionTime::DOMHighResTimeStamp coarsened_shared_current_time(Node const& iframe)
{
    return HighResolutionTime::coarsened_shared_current_time(HTML::relevant_settings_object(iframe).cross_origin_isolated_capability());
}

u32 web_html_iframe_element_parse_sandboxing_directive(size_t sandbox)
{
    auto directive = Utf16String::from_raw(sandbox);
    return to_underlying(HTML::parse_a_sandboxing_directive(directive.utf16_view()));
}

void web_html_iframe_element_start_intersection_observing(Node* iframe)
{
    iframe->document().start_intersection_observing_a_lazy_loading_element(as<Element>(*iframe));
}

void web_html_iframe_element_stop_intersection_observing(Node* iframe)
{
    iframe->document().stop_intersection_observing_a_lazy_loading_element(as<Element>(*iframe));
}

void web_html_iframe_element_queue_load_event_steps_task(Node* node)
{
    auto& iframe = as<HTML::HTMLIFrameElement>(*node);
    iframe.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(iframe), [](auto& iframe) {
        rust_html_iframe_element_run_load_event_steps(&iframe);
    }));
}

bool web_html_iframe_element_document_delays_the_load_event(Node* document)
{
    return as<Document>(*document).anything_is_delaying_the_load_event();
}

double web_html_iframe_element_coarsened_shared_current_time(Node* iframe)
{
    return coarsened_shared_current_time(*iframe);
}

size_t web_html_iframe_element_generate_a_navigation_id()
{
    return static_cast<size_t>(HTML::generate_a_navigation_id().into_raw());
}

// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-load-event-steps
void web_html_iframe_element_mark_resource_timing(Node* iframe, double start_time, void const* raw_url)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));

    // 2. Let global be element's node document's relevant global object.
    // NB: Mark resource timing takes the relevant settings object of global.
    auto& global_settings_object = HTML::relevant_settings_object(iframe->document());

    // 3. Let fallbackTimingInfo be a new fetch timing info whose start time is element's pending resource-timing start
    //    time and whose response end time is the current high resolution time given global.
    auto fallback_timing_info = Fetch::Infrastructure::FetchTimingInfo::create();
    fallback_timing_info->set_start_time(start_time);
    // AD-HOC: Use a shared time for the end time too. See the note where the pending start time is set.
    fallback_timing_info->set_end_time(coarsened_shared_current_time(*iframe));

    // 4. Mark resource timing given fallbackTimingInfo, the result of parsing element's pending resource-timing URL,
    //    "iframe", global, the empty string, a new response body info, and 0.
    // FIXME: Our URL is already parsed, how are we supposed to parse it?
    ResourceTiming::mark_resource_timing(
        fallback_timing_info,
        utf16_string_from_url_ascii(url.to_string()),
        "iframe"_utf16_fly_string,
        global_settings_object,
        Optional<Fetch::Infrastructure::Response::CacheState> {},
        Fetch::Infrastructure::Response::BodyInfo {},
        0);
}

void web_html_iframe_element_dimensions_changed(Node* iframe)
{
    CSS::Invalidation::invalidate_style_after_embedded_content_geometry_change(as<Element>(*iframe));
}

void web_html_iframe_element_margins_changed(Node* iframe)
{
    auto* document = as<HTML::HTMLIFrameElement>(*iframe).content_document_without_origin_check();
    if (!document)
        return;
    // The body's margins are hints mapped from these.
    if (auto* body = document->body())
        CSS::republish_presentational_hints(const_cast<HTML::HTMLElement&>(*body));
}

}
