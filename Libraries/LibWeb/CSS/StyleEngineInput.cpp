/*
 * Copyright (c) 2018-present, the Ladybird developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Loader/LoaderConfig.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/ForcedReadScope.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>

namespace Web::CSS {

static DOM::Document& document_of(DOM::Node const* document)
{
    return const_cast<DOM::Document&>(as<DOM::Document>(*document));
}

u8 StyleEngineFFI::web_css_preferred_color_scheme(DOM::Node const* document)
{
    return to_underlying(document_of(document).page().preferred_color_scheme());
}

bool StyleEngineFFI::web_css_is_in_rendering_update(DOM::Node const* document)
{
    auto const& event_loop = HTML::main_thread_event_loop();
    return event_loop.running_rendering_task() || event_loop.has_rendering_update_in_flight_of(document_of(document));
}

void StyleEngineFFI::web_css_request_frame(DOM::Node const* node)
{
    auto& document = document_of(node);
    set_rendering_pending(document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document.page().client().request_frame();
}

void StyleEngineFFI::web_css_enter_style_stabilization_epoch(DOM::Node const*)
{
    HTML::ForbidScript::begin(HTML::main_thread_event_loop());
    HTML::main_thread_event_loop().defer_microtask_checkpoints();
}

void StyleEngineFFI::web_css_leave_style_stabilization_epoch(DOM::Node const*)
{
    HTML::main_thread_event_loop().resume_microtask_checkpoints();
    HTML::ForbidScript::end(HTML::main_thread_event_loop());
}

void StyleEngineFFI::web_html_forbid_script()
{
    HTML::ForbidScript::begin(HTML::main_thread_event_loop());
}

void StyleEngineFFI::web_html_allow_script()
{
    HTML::ForbidScript::end(HTML::main_thread_event_loop());
}

bool StyleEngineFFI::web_css_streams_rule_writes(DOM::Node const* document_node)
{
    auto& document = document_of(document_node);
    return document.navigable() && !document.has_completed_style_update();
}

void StyleEngineFFI::web_css_for_each_user_style_source(DOM::Node const* document_node, void* context, void (*callback)(void*, FfiUserStyleSource, size_t))
{
    auto& document = document_of(document_node);
    if (auto user_style = document.page().user_style(); user_style.has_value())
        callback(context, FfiUserStyleSource::UserStyleSheet, Utf16String { *user_style }.into_raw());
    if (document.is_decoded_svg())
        return;
    auto const& origin = document.origin();
    auto top_level_origin = document.relevant_settings_object().top_level_origin().value_or(origin);
    for (auto const& selector : current_loader_config()->config.site_compatibility->data.selectors_to_hide(top_level_origin, origin))
        callback(context, FfiUserStyleSource::SelectorToHide, Utf16String::from_utf8(selector).into_raw());
}

void StyleEngineFFI::web_css_set_needs_to_record_display_list(DOM::Node* document, DisplayListInvalidation invalidate)
{
    static_assert(to_underlying(DisplayListInvalidation::No) == to_underlying(InvalidateDisplayList::No));
    static_assert(to_underlying(DisplayListInvalidation::PaintCommands) == to_underlying(InvalidateDisplayList::PaintCommands));
    static_assert(to_underlying(DisplayListInvalidation::PaintCommandsAndHitTestList) == to_underlying(InvalidateDisplayList::PaintCommandsAndHitTestList));
    as<DOM::Document>(*document).set_needs_to_record_display_list(static_cast<InvalidateDisplayList>(invalidate));
}

void StyleEngineFFI::web_css_prepare_to_disconnect(DOM::Node const* node)
{
    HTML::main_thread_event_loop().prepare_to_disconnect(const_cast<DOM::Node&>(*node));
}

void StyleEngineFFI::web_css_prepare_to_take_frame_in(DOM::Node const* element)
{
    auto& document = const_cast<DOM::Document&>(element->document());
    auto& event_loop = HTML::main_thread_event_loop();
    event_loop.observe_intersections_in_layout_in_flight_of(document);
    // NB: A read that waits for the frame in flight has it skip a layout it has not begun, which the rendering update
    //     then runs itself, along with the style script writes after the read. The transitions that starts are the next
    //     update's, so where there may be any, the layout runs now for the update to go on from as it flew.
    if (!event_loop.running_rendering_task() && event_loop.has_rendering_update_in_flight_of(document) && event_loop.lays_out_rendering_update_in_flight()
        && StyleEngineFFI::style_engine_css_transitions_may_observe_style_changes(document.render_host())) {
        Layout::ForcedReadScope read { document };
        Layout::RustFFI::document_host_take_whole_frame_in(document.render_host(), read);
    }
}

void StyleEngineFFI::web_css_update_view_transition_pseudo_element_styles(DOM::Node const* document)
{
    const_cast<DOM::Document&>(document->document()).update_view_transition_pseudo_element_styles();
}

}
