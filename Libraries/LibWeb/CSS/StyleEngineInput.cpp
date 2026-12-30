/*
 * Copyright (c) 2018-present, the Ladybird developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleInvalidation.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Namespace.h>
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

static Parser::ValueParserFFI::NativeStyleSheet const* native_of(StyleSheetState const* sheet)
{
    return sheet ? sheet->native_sheet().handle() : nullptr;
}

static DOM::Document& document_of(DOM::Node const* document)
{
    return const_cast<DOM::Document&>(as<DOM::Document>(*document));
}

static StyleSheetState& state_of(void const* companion)
{
    return const_cast<StyleSheetState&>(*static_cast<StyleSheetState const*>(companion));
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

void StyleEngineFFI::web_css_sheet_lend_base_url(void const* companion, DOM::Node const* document_node, void* context, void (*call)(void*, ReadonlySpan<u8>))
{
    if (auto base_url = state_of(companion).style_resource_base_url(); base_url.has_value()) {
        auto serialized_base_url = base_url->serialize();
        call(context, serialized_base_url.bytes());
        return;
    }
    call(context, document_node ? document_of(document_node).serialized_base_url().bytes() : ReadonlyBytes {});
}

bool StyleEngineFFI::web_css_sheet_resolves_against_api_base_url(void const* companion, DOM::Node const* document)
{
    auto const& sheet = state_of(companion);
    return !sheet.base_url().has_value() && !sheet.location().has_value() && sheet.owning_document().ptr() == document;
}

void StyleEngineFFI::web_css_sheet_recalculate_rule_caches(void const* companion)
{
    state_of(companion).recalculate_rule_caches();
}

void StyleEngineFFI::web_css_sheet_state_ref(void const* companion)
{
    state_of(companion).ref();
}

void StyleEngineFFI::web_css_sheet_state_unref(void const* companion)
{
    state_of(companion).unref();
}

void StyleEngineFFI::web_css_sheet_state_visit_edges(void const* companion, void* visitor)
{
    state_of(companion).visit_edges(*static_cast<GC::Cell::Visitor*>(visitor));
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
        Painting::repaint_after_style_change(*layout_node, decode_style_invalidation(invalidation));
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
    auto const invalidation = decode_style_invalidation(packed_invalidation);
    if (invalidation.cursor_changed)
        document.set_cursor_may_be_stale();
    if (!invalidation.needs_repaint()) {
        if (invalidation.background_visibility_changed) {
            if (auto navigable = document.navigable())
                navigable->invalidate_cached_background_darkness();
        }
        return;
    }
    if (invalidation.invalidates_hit_test_display_list())
        document.set_needs_to_record_display_list();
    else
        document.set_needs_to_record_display_list_keeping_hit_test_items_on_screen();
}

// The sheet is named rather than asked for, because removing a rule from its list detaches it: by
// the time this runs the rule no longer knows where it was.
// The key the document's user-agent and user sheets are collected under: its mode, whether it holds MathML or SVG, its
// kind, and its user sheet, which is rebuilt rather than edited.
static StyleEngineFFI::FfiNonAuthorSheetsKey non_author_style_sheets_key(DOM::Document& document)
{
    auto style_scope = document.style_scope();
    style_scope.build_user_style_sheet_if_needed();
    return {
        .in_quirks_mode = document.in_quirks_mode(),
        .namespace_style_sheets = to_underlying(document.namespace_style_sheets()),
        .is_html_document = document.document_type() == DOM::Document::Type::HTML,
        .user_style_sheet = style_scope.user_style_sheet() ? style_scope.user_style_sheet()->native_sheet().identity() : 0,
        .content_blocker_sheet = style_scope.content_blocker_sheet() ? style_scope.content_blocker_sheet()->native_sheet().identity() : 0,
        .site_compatibility_sheet = style_scope.site_compatibility_sheet() ? style_scope.site_compatibility_sheet()->native_sheet().identity() : 0,
        .injected_user_style_sheets_version = style_scope.injected_user_style_sheets_version(),
    };
}

// Whether the user-agent and user sheets the document's scope holds are the ones recorded with the style engine, in
// order.
bool non_author_stylesheets_are_recorded(DOM::Document const& document)
{
    auto& mutable_document = const_cast<DOM::Document&>(document);
    auto key = non_author_style_sheets_key(mutable_document);
    return StyleEngineFFI::style_engine_non_author_sheets_are_recorded(mutable_document.style_computer().style_engine().host(), &key);
}

void record_non_author_stylesheets(DOM::Document& document)
{
    // OPTIMIZATION: The sheets follow from the key, so an unchanged key leaves nothing to collect or compare.
    auto key = non_author_style_sheets_key(document);
    if (StyleEngineFFI::style_engine_non_author_sheets_are_recorded(document.style_computer().style_engine().host(), &key))
        return;

    Vector<NonnullRefPtr<StyleSheetState>> sheets;
    Vector<Parser::ValueParserFFI::NativeStyleSheet const*> native_sheets;
    Vector<StyleEngineFFI::FfiCascadeOrigin> origins;
    for (auto origin : { CascadeOrigin::UserAgent, CascadeOrigin::User }) {
        document.style_scope().for_each_stylesheet(origin, [&](StyleSheetState& sheet) {
            sheets.append(sheet);
            native_sheets.append(native_of(&sheet));
            origins.append(origin == CascadeOrigin::UserAgent ? StyleEngineFFI::FfiCascadeOrigin::UserAgent : StyleEngineFFI::FfiCascadeOrigin::User);
        });
    }
    StyleEngineFFI::rust_sheet_record_non_author_sheets(&document, &key, native_sheets.span(), origins.span(), &document, [](void* opaque) -> u32 {
        auto& document = *static_cast<DOM::Document*>(opaque);
        document.flush_deferred_style_change_event();
        u32 sheet_id = 0;
        document.style_scope().for_each_css_style_sheet([&](StyleSheetState& sheet) {
            if (sheet_id == 0)
                sheet_id = sheet.style_engine_sheet_id().value();
        });
        return sheet_id;
    });
}

// OPTIMIZATION: A document records its user-agent and user sheets once it knows its mode, which decides which user-agent
//               sheets it takes and how their selectors compile, rather than in its first style update. The render
//               owner takes their rules in beside the parser, compiling the selectors of the user agent rules the
//               process has not compiled yet, so the first style update does not wait on it.
// NB: Called by Rust/src/html/parser.rs.
extern "C" void web_html_parser_prepare_non_author_stylesheets(DOM::Document&);
void web_html_parser_prepare_non_author_stylesheets(DOM::Document& document)
{
    // NB: A document nothing renders, as DOMParser makes, never styles anything.
    if (!document.navigable())
        return;
    record_non_author_stylesheets(document);
    StyleEngineFFI::style_engine_stream_rule_writes(document.style_computer().style_engine().host());
}

}
