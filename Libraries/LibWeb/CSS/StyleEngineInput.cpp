/*
 * Copyright (c) 2018-present, the Ladybird developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Loader/LoaderConfig.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>

namespace Web::CSS {

static constexpr StyleNodeID no_style_node;

static StyleEngine* style_engine_for(DOM::Node& node)
{
    if (!node.is_connected() || !node.document().style_engine_tracks_tree())
        return nullptr;
    return &node.document().style_computer().style_engine();
}

// The engine a fact of the element is recorded into, once the element has taken its style node identity.
static StyleEngine* style_engine_for_identified(DOM::Element& element)
{
    auto* style_engine = style_engine_for(element);
    return style_engine && element.style_node_id() != no_style_node ? style_engine : nullptr;
}

// The document's identity, minted before anything connects under it.
//
// The document is not an element and gets no style, but it is the parent the document element's place in the DOM
// child sequence names, and so the root the sequence can be walked from. It is deliberately kept out of the
// element-only relation columns: a selector that reaches for the document element's parent must still find nothing.
void record_document_tree_tracked(DOM::Document& document)
{
    if (document.style_node_id() != no_style_node)
        return;
    auto& style_engine = document.style_computer().style_engine();
    document.set_style_node_id(style_engine.mint_style_node());
    StyleEngineFFI::style_engine_mark_relation_only_style_node(style_engine.host(), document.style_node_id());
    // The viewport's row answers by the document's name, which the document's identity carries.
    StyleEngineFFI::style_engine_set_element_unique_node_id(style_engine.host(), document.style_node_id(), static_cast<u64>(document.unique_id().value()));
}

Layout::RustFFI::DocumentHost const* style_engine_host_for_identified(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    return style_engine ? style_engine->host() : nullptr;
}

static DOM::Document& document_of(DOM::Node const* document)
{
    return const_cast<DOM::Document&>(as<DOM::Document>(*document));
}

void StyleEngineFFI::web_css_font_computer_step(DOM::Node const* document, FontComputerStep step)
{
    auto const& font_computer = document_of(document).font_computer();
    switch (step) {
    case FontComputerStep::Publish:
        web_css_font_computer_publish(font_computer);
        return;
    case FontComputerStep::TakeInResolutionsAgainstOlderTables:
        web_css_font_computer_take_in_resolutions_against_older_tables(font_computer);
        return;
    case FontComputerStep::DidEndFlownStyleDrain:
        web_css_font_computer_did_end_flown_style_drain(font_computer);
        return;
    }
    VERIFY_NOT_REACHED();
}

void const* StyleEngineFFI::web_css_style_engine_host(DOM::Node const* document)
{
    return document_of(document).style_computer().style_engine().host();
}

void StyleEngineFFI::web_css_lend_media_environment(DOM::Node const* document_node, MediaEnvironmentReaders readers, void* context, void (*call)(void*, Parser::ValueParserFFI::FfiMediaEnvironment))
{
    auto& document = document_of(document_node);
    MediaEnvironmentSnapshot environment { document };
    call(context, environment.ffi_environment(readers == MediaEnvironmentReaders::MediaRules ? &document.steady_viewport_for_media_rules() : &document.steady_viewport_for_media_query_lists()));
}

void StyleEngineFFI::web_css_note_matching_dark_color_scheme_query(DOM::Node const* document)
{
    document_of(document).did_match_dark_color_scheme_query();
}

void StyleEngineFFI::web_css_enter_style_stabilization_epoch(DOM::Node const* document)
{
    document_of(document).did_enter_style_stabilization_epoch();
}

void StyleEngineFFI::web_css_leave_style_stabilization_epoch(DOM::Node const* document)
{
    document_of(document).did_leave_style_stabilization_epoch();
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
    callback(context, FfiUserStyleSource::ContentBlockerStyleSheet, Utf16String { document.content_blocker_style_sheet() }.into_raw());
    if (document.is_decoded_svg())
        return;
    auto const& origin = document.origin();
    auto top_level_origin = document.relevant_settings_object().top_level_origin().value_or(origin);
    for (auto const& selector : current_loader_config()->config.site_compatibility->data.selectors_to_hide(top_level_origin, origin))
        callback(context, FfiUserStyleSource::SelectorToHide, Utf16String::from_utf8(selector).into_raw());
}

void const* StyleEngineFFI::web_css_layout_node_arena_host(DOM::Node const* document_node, bool create)
{
    auto& document = document_of(document_node);
    if (create)
        return document.layout_node_arena().host();
    auto* arena = document.layout_node_arena_if_created();
    return arena ? arena->host() : nullptr;
}

static DOM::AbstractElement abstract_element_from_rust(DOM::Node const* element, u8 pseudo_element)
{
    auto& originating_element = const_cast<DOM::Element&>(as<DOM::Element>(*element));
    if (pseudo_element == NumericLimits<u8>::max())
        return { originating_element };
    return { originating_element, static_cast<PseudoElement>(pseudo_element) };
}

static Layout::NodeWithStyle* unsafe_layout_node_of(DOM::AbstractElement target, Layout::BegunRead const& read)
{
    if (auto pseudo_element = target.pseudo_element(); pseudo_element.has_value())
        return target.element().pseudo_element_unsafe_layout_node(read, *pseudo_element);
    return target.element().unsafe_layout_node(read);
}

void StyleEngineFFI::web_css_apply_animated_style_to_layout_node(DOM::Node* element, u8 pseudo_element, Layout::BegunRead const* read, FfiAnimationInvalidation const* invalidation)
{
    auto target = abstract_element_from_rust(element, pseudo_element);
    if (auto* layout_node = unsafe_layout_node_of(target, *read))
        layout_node->apply_animated_style(target.element().installed_style(target.pseudo_element()), *invalidation);
}

void StyleEngineFFI::web_css_repaint_layout_node_after_animated_style_change(DOM::Node* element, u8 pseudo_element, Layout::BegunRead const* read, u32 invalidation)
{
    auto* layout_node = unsafe_layout_node_of(abstract_element_from_rust(element, pseudo_element), *read);
    if (layout_node && Painting::has_committed_box(*layout_node))
        Painting::repaint_after_style_change(*layout_node, invalidation);
}

void StyleEngineFFI::web_css_schedule_accumulated_visual_context_update(DOM::Node* element, u8 pseudo_element, Layout::BegunRead const* read, bool structure)
{
    auto scope = structure ? DOM::Document::AccumulatedVisualContextUpdateScope::Structure : DOM::Document::AccumulatedVisualContextUpdateScope::Values;
    auto target = abstract_element_from_rust(element, pseudo_element);
    if (!target.pseudo_element().has_value()) {
        element->document().schedule_accumulated_visual_context_update(*read, target.element(), scope);
        return;
    }

    // NB: Element-reference pseudo elements (e.g. ::placeholder) are not synthetic, so schedule their
    //     layout node directly instead of going through the owning element.
    if (auto* layout_node = unsafe_layout_node_of(target, *read))
        element->document().schedule_accumulated_visual_context_update(*layout_node, scope);
}

void StyleEngineFFI::web_css_request_document_repaint(DOM::Node* document, DisplayListInvalidation invalidate)
{
    static_assert(to_underlying(DisplayListInvalidation::No) == to_underlying(InvalidateDisplayList::No));
    static_assert(to_underlying(DisplayListInvalidation::PaintCommands) == to_underlying(InvalidateDisplayList::PaintCommands));
    static_assert(to_underlying(DisplayListInvalidation::PaintCommandsAndHitTestList) == to_underlying(InvalidateDisplayList::PaintCommandsAndHitTestList));
    Painting::request_document_repaint(as<DOM::Document>(*document), static_cast<InvalidateDisplayList>(invalidate));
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
        && document.layout_node_arena_if_created() && document.style_computer().style_engine().css_transitions_may_observe_style_changes()) {
        Layout::ForcedReadScope read { document };
        Layout::RustFFI::document_host_take_whole_frame_in(document.layout_node_arena_if_created()->host(), read);
    }
}

void StyleEngineFFI::web_css_update_view_transition_pseudo_element_styles(DOM::Node const* document)
{
    const_cast<DOM::Document&>(document->document()).update_view_transition_pseudo_element_styles();
}

void StyleEngineFFI::web_css_apply_document_style_invalidation(DOM::Node const* document_node, u32 packed_invalidation)
{
    auto& document = document_of(document_node);
    auto const repaint = rust_repaint_after_style_change(packed_invalidation);
    if (repaint.cursor_changed)
        document.set_cursor_may_be_stale();
    if (repaint.background_visibility_changed) {
        if (auto navigable = document.navigable())
            navigable->invalidate_cached_background_darkness();
    }
    if (repaint.display_lists == DisplayListInvalidation::No)
        return;
    if (repaint.display_lists == DisplayListInvalidation::PaintCommandsAndHitTestList)
        document.set_needs_to_record_display_list();
    else
        document.set_needs_to_record_display_list_keeping_hit_test_items_on_screen();
}

}
