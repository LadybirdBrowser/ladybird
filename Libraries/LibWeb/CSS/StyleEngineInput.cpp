/*
 * Copyright (c) 2018-present, the Ladybird developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleInvalidation.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMeterElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/HTMLProgressElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLTableCellElement.h>
#include <LibWeb/HTML/HTMLTableColElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/MathML/TagNames.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWeb/SVG/SVGMaskElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>
#include <LibWeb/SVG/SVGSwitchElement.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>

namespace Web::CSS {

static void record_element_inline_style_properties(DOM::Element&);
static void publish_element_replaced_content_input(DOM::Element&, StyleEngine&);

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

// The same, once the element's initial features are published too. Until they are, they will say what it is.
static StyleEngine* style_engine_for_published(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    return style_engine && !element.initial_style_features_pending() ? style_engine : nullptr;
}

// How many nodes ahead a loop over a big list of nodes asks for their memory.
static constexpr size_t nodes_ahead = 8;

// Asks for the memory of a node whose kind isn't known yet, which reading its kind would wait for.
static void prefetch_node(DOM::Node const& node)
{
    auto const* bytes = reinterpret_cast<u8 const*>(&node);
    for (size_t offset = 0; offset < sizeof(DOM::Element); offset += 64)
        __builtin_prefetch(bytes + offset);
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

// A node that is no element hovers the element it is inside of.
static DOM::Element const* hovered_element_of(DOM::Node const* node)
{
    if (!node)
        return nullptr;
    if (auto const* element = as_if<DOM::Element>(*node))
        return element;
    return node->parent_element().ptr();
}

void StyleEngineFFI::web_css_publish_presentational_hints(DOM::Node const* element)
{
    publish_presentational_hints(const_cast<DOM::Element&>(as<DOM::Element>(*element)));
}

void publish_presentational_hints(DOM::Element& element)
{
    // OPTIMIZATION: Rust already has all the hints for SVG elements without link hints.
    if (element.is_svg_element()
        && !element.matches_link_pseudo_class()
        && !element.matches_visited_pseudo_class()) {
        if (auto* engine = style_engine_for_published(element)) {
            StyleEngineFFI::style_engine_publish_svg_presentation_attributes(engine->host(), &element);
            return;
        }
    }
    StyleComputer::collect_presentational_hint_properties({ element });
}

// An element's hints move when something beside its own attributes that they are mapped from
// moves: the table a cell is under, the <source> an image takes its dimensions from, the body's
// link colours for a link, an input entering or leaving the Image Button state. Publish them again.
void republish_presentational_hints(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;
    publish_presentational_hints(element);
    // The hints moved, and so does the style they are cascaded into.
    record_element_declarations_changed(element, ElementDeclarationKind::SvgPresentationAttribute, true, true);
}

void StyleEngineFFI::web_css_republish_active_link_color_hint(DOM::Node const* element)
{
    if (element->document().active_link_color().has_value())
        republish_presentational_hints(const_cast<DOM::Element&>(as<DOM::Element>(*element)));
}

// Whether the element has hints to publish that come from beside its own presentational attributes.
static bool element_has_presentational_hints_from_context(DOM::Element const& element, bool is_link)
{
    if (element.is_svg_element())
        return true;
    // A table cell can take hints from its table's border and cellpadding, and an image from its
    // <picture>'s <source>, without a presentational attribute of its own.
    if (element.namespace_uri() == Namespace::HTML && first_is_one_of(element.local_name(), HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::img))
        return true;
    // A body takes its margins from its frame's marginwidth and marginheight.
    if (is<HTML::HTMLBodyElement>(element)) {
        if (auto navigable = element.document().navigable(); navigable && navigable->container()
            && (navigable->container()->has_attribute(HTML::AttributeNames::marginwidth) || navigable->container()->has_attribute(HTML::AttributeNames::marginheight)))
            return true;
    }
    // A body's link, vlink and alink attributes are presentational hints on every link, by the
    // link's :link, :visited and :active state.
    return is_link && (element.document().normal_link_color().has_value() || element.document().visited_link_color().has_value() || element.document().active_link_color().has_value());
}

static void set_replaced_content_input(StyleEngine& style_engine, StyleNodeID node, StyleEngineFFI::FfiReplacedContentInputKind kind, u8 present, u32 first, u32 second = 0, u32 third = 0, u32 fourth = 0)
{
    u32 const values[] { first, second, third, fourth };
    StyleEngineFFI::style_engine_set_element_replaced_content_input(style_engine.host(), node, to_underlying(kind), present, values);
}

static void set_natural_size_input(StyleEngine& style_engine, StyleNodeID node, SizeWithAspectRatio const& natural_size, StyleEngineFFI::FfiReplacedContentInputKind kind = StyleEngineFFI::FfiReplacedContentInputKind::NaturalSize)
{
    using Present = StyleEngineFFI::FfiReplacedContentInputPresent;
    u8 present = 0;
    u32 values[4] {};
    if (natural_size.width.has_value()) {
        present |= to_underlying(Present::First);
        values[0] = bit_cast<u32>(natural_size.width->raw_value());
    }
    if (natural_size.height.has_value()) {
        present |= to_underlying(Present::Second);
        values[1] = bit_cast<u32>(natural_size.height->raw_value());
    }
    if (natural_size.aspect_ratio.has_value()) {
        present |= to_underlying(Present::ThirdAndFourth);
        values[2] = bit_cast<u32>(natural_size.aspect_ratio->numerator().raw_value());
        values[3] = bit_cast<u32>(natural_size.aspect_ratio->denominator().raw_value());
    }
    set_replaced_content_input(style_engine, node, kind, present, values[0], values[1], values[2], values[3]);
}

// An image box's natural size: its image's, or zero while no image is available.
static void set_image_natural_size_input(StyleEngine& style_engine, StyleNodeID node, DOM::Element const& element)
{
    auto image = HTML::shown_image_of(element);
    if (!image->data) {
        set_natural_size_input(style_engine, node, { 0, 0, {} });
        return;
    }
    set_natural_size_input(style_engine, node, image->natural_size);
}

// What the element gives the natural size of its replaced content, which layout resolves against the style of the
// element's box: what its attributes say, or the size of what it has loaded.
void record_element_replaced_content_input(DOM::Element& element)
{
    if (auto* style_engine = style_engine_for_identified(element))
        publish_element_replaced_content_input(element, *style_engine);
}

static void publish_element_replaced_content_input(DOM::Element& element, StyleEngine& style_engine)
{
    using Kind = StyleEngineFFI::FfiReplacedContentInputKind;
    auto node = element.style_node_id();
    if (auto const* text_area = as_if<HTML::HTMLTextAreaElement>(element)) {
        set_replaced_content_input(style_engine, node, Kind::TextArea, 0, DOM::RustFFI::rust_html_text_area_cols(text_area), DOM::RustFFI::rust_html_text_area_rows(text_area));
        return;
    }
    if (auto const* image = as_if<HTML::HTMLImageElement>(element)) {
        set_image_natural_size_input(style_engine, node, *image);
        return;
    }
    if (is<HTML::HTMLEmbedElement>(element) || is<HTML::HTMLObjectElement>(element)) {
        // An embed or object representing its content navigable is sized from the SVG document it shows.
        if (auto natural_size = HTML::natural_size_of_shown_content_document(as<HTML::NavigableContainer>(element)); natural_size.has_value())
            set_natural_size_input(style_engine, node, *natural_size);
        else
            set_image_natural_size_input(style_engine, node, element);
        return;
    }
    if (auto const* input = as_if<HTML::HTMLInputElement>(element)) {
        // An image button's box is an image box, which no size attribute sizes.
        if (HTML::input_type_state(*input) == HTML::InputTypeState::ImageButton) {
            set_image_natural_size_input(style_engine, node, *input);
            return;
        }
        if (HTML::input_type_state(*input) == HTML::InputTypeState::Range) {
            set_replaced_content_input(style_engine, node, Kind::RangeInput, 0, 0);
            return;
        }
        auto kind = Kind::Input;
        switch (HTML::input_type_state(*input)) {
        case HTML::InputTypeState::Text:
        case HTML::InputTypeState::Search:
        case HTML::InputTypeState::URL:
        case HTML::InputTypeState::Telephone:
        case HTML::InputTypeState::Email:
        case HTML::InputTypeState::Password:
        case HTML::InputTypeState::Number:
            kind = Kind::TextEntryInput;
            break;
        default:
            break;
        }
        auto number_size = DOM::RustFFI::rust_html_input_number_size_in_characters(input);
        auto has_number_size = number_size != 0;
        auto size = has_number_size ? number_size : DOM::RustFFI::rust_html_input_size(input);
        auto has_date_picker = HTML::input_has_type_fact(*input, DOM::RustFFI::INPUT_FACT_HAS_DATE_PICKER);
        set_replaced_content_input(style_engine, node, kind, 0, size, has_number_size, DOM::RustFFI::rust_html_input_should_apply_middle_ellipsis(input), has_date_picker);
        return;
    }
    if (auto const* video = as_if<HTML::HTMLVideoElement>(element)) {
        set_natural_size_input(style_engine, node, HTML::natural_video_element_size(*video));
        return;
    }
    if (auto const* image = as_if<SVG::SVGImageElement>(element)) {
        // An SVG <image> takes its image's natural size as the image reports it, and the default object size once
        // something has decoded.
        auto shown_image = HTML::shown_image_of(*image);
        set_natural_size_input(style_engine, node, shown_image->natural_size, shown_image->data ? Kind::DecodedSvgImage : Kind::NaturalSize);
        return;
    }
    if (auto const* canvas = as_if<HTML::HTMLCanvasElement>(element))
        set_replaced_content_input(style_engine, node, Kind::Canvas, 0, DOM::RustFFI::rust_html_canvas_width(canvas), DOM::RustFFI::rust_html_canvas_height(canvas));
}

DOM::Node const* StyleEngineFFI::web_css_begin_subtree_arrivals(DOM::Node const* document_node)
{
    return hovered_element_of(as<DOM::Document>(*document_node).hovered_node());
}

void StyleEngineFFI::web_css_set_element_style_node_id(DOM::Node const* node, u32 style_node)
{
    const_cast<DOM::Element&>(as<DOM::Element>(*node)).set_style_node_id(StyleNodeID { style_node });
}

DOM::Node const* StyleEngineFFI::web_css_hovered_element(DOM::Node const* document)
{
    return hovered_element_of(as<DOM::Document>(*document).hovered_node());
}

void StyleEngineFFI::web_css_element_arrival_facts(DOM::Node const* element_node, u8 asks, FfiElementArrivalFacts* facts)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    // OPTIMIZATION: A style attribute whose declarations script changed is written only where something of the engine
    //               reads the attribute, so that the engine reads it as it is. Where nothing does, the engine leaves
    //               the attribute out of the row, and the document writes it for the first style update that
    //               something reads it at (see synchronize_dirty_style_attributes() in Rust/src/css/style/document_style.rs).
    if (asks & ARRIVAL_ASKS_SYNCHRONIZE_ATTRIBUTES)
        element.synchronize_all_attributes();

    // NB: libweb_rust works out the other states, see Rust/src/css/element_states.rs.
    auto set = [&](FfiStateFact fact, bool matches) {
        if (matches)
            facts->states |= static_cast<u64>(1) << to_underlying(fact);
    };
    set(FfiStateFact::Target, element.is_target());
    set(FfiStateFact::PictureInPicture, element.is_picture_in_picture_element());
    if (asks & ARRIVAL_ASKS_LOCAL_LINK)
        set(FfiStateFact::LocalLink, element.matches_local_link_pseudo_class());
    if (asks & ARRIVAL_ASKS_MEDIA_STATES) {
        for (auto fact : { FfiStateFact::Buffering, FfiStateFact::Muted, FfiStateFact::Paused, FfiStateFact::Playing, FfiStateFact::Seeking, FfiStateFact::Stalled })
            set(fact, web_css_element_matches_state_fact(&element, to_underlying(fact)));
    }

    // NB: Whether scripting is enabled is asked here, as the facts are, rather than across the boundary once more.
    if (element.local_name() == HTML::TagNames::noscript && element.document().is_scripting_enabled())
        facts->answers |= ARRIVAL_ANSWERS_NOSCRIPT_WITHOUT_BOX;
    // arrival_states() has already tested :link and :visited for this element.
    bool const is_link = facts->states & (static_cast<u64>(1) << to_underlying(FfiStateFact::AnyLink));
    if (element_has_presentational_hints_from_context(element, is_link))
        facts->answers |= ARRIVAL_ANSWERS_HINTS_FROM_CONTEXT;
    if (element.has_inline_style_declarations())
        facts->answers |= ARRIVAL_ANSWERS_HAS_INLINE_STYLE;
}

void StyleEngineFFI::web_css_publish_element_beside_row(DOM::Node const* element_node, u8 publishes)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    if ((publishes & BESIDE_ROW_PARTS_AND_INLINE_STYLE) && element.has_inline_style_declarations())
        record_element_inline_style_properties(element);
    if (publishes & BESIDE_ROW_HINTS)
        publish_presentational_hints(element);
    if (publishes & BESIDE_ROW_REPLACED_CONTENT)
        publish_element_replaced_content_input(element, element.document().style_computer().style_engine());
}

void StyleEngineFFI::web_css_publish_dom_paint_facts_of_arrivals(DOM::Node const* document_node, GC::Ref<DOM::Node> const* nodes, size_t count)
{
    auto const& document = as<DOM::Document>(*document_node);
    auto focused_area = document.focused_area();
    auto const* focused_text_control = is<HTML::FormAssociatedTextControlElement>(focused_area.ptr()) ? focused_area.ptr() : nullptr;
    for (size_t index = 0; index < count; ++index) {
        auto const& node = nodes[index];
        if (index + nodes_ahead < count)
            prefetch_node(*nodes[index + nodes_ahead]);
        // A node arriving with a fresh identity has no paint facts yet and no box to mark. Publish
        // only non-default facts for the layout tree builder to pick up when it creates a box.
        if (auto facts = Layout::Node::dom_paint_facts_of(node.ptr()); facts != 0 && node->style_node_id() != 0) {
            auto& owner = node->document();
            owner.set_may_have_dom_paint_facts();
            style_engine_set_node_dom_paint_facts(owner.style_computer().style_engine().host(), node->style_node_id(), facts);
        }
        // The node may also be in the shadow tree of the focused text control.
        if (focused_text_control) {
            if (auto* shadow_root = as_if<DOM::ShadowRoot>(node->root()); shadow_root && DOM::host_of(*shadow_root) == focused_text_control)
                DOM::RustFFI::rust_html_publish_is_in_focused_text_control(node.ptr(), true);
        }
    }
}

void StyleEngineFFI::web_css_finish_subtree_arrivals(GC::Ref<DOM::Node> const* roots, size_t root_count)
{
    // The insertion that connected a subtree marked it for the layout tree build under the identity it did not have
    // yet, so the mark is made here, as the insertion would have made it.
    for (size_t i = 0; i < root_count; ++i) {
        auto const* parent = roots[i]->parent();
        if (parent && (parent->is_html_style_element() || parent->is_svg_style_element()) && !parent->may_have_layout_box())
            continue;
        roots[i]->set_needs_layout_tree_update(DOM::RustFFI::LayoutTreeUpdateReason::NodeInsertBefore);
    }
}

void StyleEngineFFI::web_css_republish_context_of_moved_subtree(DOM::Node const* element_node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    auto& style_engine = element.document().style_computer().style_engine();

    // Whether an SVG element's position must become static, and whether it gets a box at all, depends on the
    // elements above it. A preserved move changes that chain without giving the moved subtree another arrival
    // notification.
    element.for_each_shadow_including_inclusive_descendant([&](auto& node) {
        if (auto* descendant = as_if<DOM::Element>(node); descendant && descendant->namespace_uri() == Namespace::SVG && descendant->style_node_id() != no_style_node) {
            StyleEngineFFI::style_engine_record_element_facts(descendant, StyleEngineFFI::ELEMENT_FACTS_ADJUSTMENT | StyleEngineFFI::ELEMENT_FACTS_BOX_KIND);
            style_engine.record_derived_element_style_input_change(descendant->style_node_id(), StyleEngine::RecomputeStyle);
        }
        // A table cell's hints come from the table it is now under.
        if (auto* descendant = as_if<DOM::Element>(node); descendant && descendant->namespace_uri() == Namespace::HTML && descendant->style_node_id() != no_style_node
            && first_is_one_of(descendant->local_name(), HTML::TagNames::td, HTML::TagNames::th))
            republish_presentational_hints(*descendant);
        return TraversalDecision::Continue;
    });

    // Moving to a different parent changes the inherited input even if the moved element
    // matches exactly the same rules. Recomputing its style lets ordinary inherited-style
    // propagation carry any change through its light and shadow subtrees.
    style_engine.record_derived_element_style_input_change(element.style_node_id(), StyleEngine::RecomputeStyle);
}

void StyleEngineFFI::web_css_mark_boxes_after_language_change(DOM::Node const* node)
{
    Layout::RustFFI::FfiBoxMarks marks {};
    marks.language_changed = true;
    if (auto const* document = as_if<DOM::Document>(*node)) {
        Painting::request_document_repaint(*document, Painting::display_list_invalidation_of(marks));
        return;
    }
    auto const& element = as<DOM::Element>(*node);
    auto const* arena = element.document().layout_node_arena_if_created();
    element.for_each_synthetic_pseudo_element([&](PseudoElement pseudo_element) {
        Layout::RustFFI::render_state_mark_pseudo_element_box(arena->host(), element.style_node_id().value(), Layout::Node::encode_generated_for(pseudo_element), marks);
    });
}

Layout::RustFFI::DocumentHost const* style_engine_host_for_identified(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    return style_engine ? style_engine->host() : nullptr;
}

// An element can arrive with a style attribute already written, so this is published on arrival as
// well as when the block is edited.
static void record_element_inline_style_properties(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;
    style_engine->set_element_inline_style_properties(element.style_node_id(), element.inline_style_declarations());
}

// The hints an element's attributes map to, published at its arrival, wherever what they are mapped
// from moves, and from where the cascade collects them.
void record_element_presentational_hint_properties(DOM::Element& element, ReadonlySpan<PresentationalHint> hints)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;
    // NB: The SvgPresentationAttribute kind is the one whose declarations the engine takes as
    //     current: every element's hints are published where they move.
    style_engine->set_element_presentational_hint_properties(element.style_node_id(), StyleEngineFFI::FfiElementDeclarationKind::SvgPresentationAttribute, hints);
}

void record_element_declarations_changed(DOM::Element& element, ElementDeclarationKind kind, bool had_declarations, bool has_declarations)
{
    element.document().flush_deferred_style_change_event();
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;
    if (!had_declarations && !has_declarations)
        return;

    // The block's contents moved even where the CSSOM object did not, so the identity that makes
    // this a change is a version rather than the object's address. The engine mints it as it
    // applies the delta.
    style_engine->record_element_declaration_delta({
        .node = element.style_node_id().value(),
        .old_block = had_declarations ? 1u : 0u,
        .new_block = has_declarations ? 1u : 0u,
    });

    // The properties the block covers are published from wherever the block is built. Inline style
    // is built here, because the CSSOM object is the block; a hint is built by the cascade.
    if (kind == ElementDeclarationKind::InlineStyle)
        record_element_inline_style_properties(element);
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

void StyleEngineFFI::web_css_prepare_for_inline_style_change(DOM::Node const* element)
{
    const_cast<DOM::Element&>(as<DOM::Element>(*element)).prepare_for_inline_style_change();
}

bool StyleEngineFFI::web_css_defer_inline_style_attribute_update(DOM::Node const* node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*node));
    if (!element.can_defer_inline_style_attribute_update())
        return false;
    element.did_update_inline_style();
    return true;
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

bool element_validity_is_withheld(DOM::Element& element)
{
    auto* style_engine = style_engine_for(element);
    return style_engine && StyleEngineFFI::document_host_withholds_validity(style_engine->host());
}

bool can_record_element_state_change(DOM::Element& element)
{
    // A state an element waiting in a display:none subtree takes matters where a `:has()` argument may reach the
    // element by a state, for style_engine_record_element_state_changed() to release the children waiting with it.
    if (element.style_node_id() == no_style_node) {
        if (!element.is_connected() || element.document().style_engine_notes_arrivals_without_waiting_children())
            return false;
        return StyleEngineFFI::style_engine_waiting_element_state_change_matters(&element);
    }
    return style_engine_for_published(element);
}

void defer_validity_states(DOM::Element& element)
{
    // An element waiting in a display:none subtree has no identity to defer under, and the state it takes may release
    // the children waiting with it.
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine) {
        Invalidation::record_validity_states(element);
        return;
    }
    if (!element_validity_is_withheld(element))
        style_engine->defer_element_validity_states(element);
}

void StyleEngineFFI::web_css_record_element_id_changed(DOM::Node const* node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*node));
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine) {
        if (element.id().has_value())
            StyleEngineFFI::style_engine_record_waiting_element_name_changed(&element, element.id()->raw_identity(), false);
        return;
    }

    // NB: libweb_rust has staged the element's new ID with the engine, see Rust/src/dom/attributes.rs.
    if (element.is_svg_geometry_element())
        style_engine->record_derived_element_style_input_change(element.style_node_id(), StyleEngine::PublishedStyle | StyleEngine::RecomputeStyle);
}

void record_element_attribute_changed(DOM::Element& element, Utf16FlyString const& name, Optional<Utf16FlyString> const& namespace_uri, Optional<Utf16String> const& old_value, Optional<Utf16String> const& new_value)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine) {
        if (!old_value.has_value() && new_value.has_value())
            StyleEngineFFI::style_engine_record_waiting_element_name_changed(&element, name.raw_identity(), true);
        return;
    }
    if (!old_value.has_value() && !new_value.has_value())
        return;

    // These two are what a heading level counts, and they answer for every heading beneath them.
    if (name == HTML::AttributeNames::headingoffset || name == HTML::AttributeNames::headingreset)
        StyleEngineFFI::style_engine_record_heading_levels_in_subtree(&element);

    // Attribute presence decides whether the element cascades presentational hints. Changing
    // only a value cannot move that fact, except for an input's type, which also decides its
    // box adjustments and whether it supports dimension attributes.
    if (old_value.has_value() != new_value.has_value() || name == HTML::AttributeNames::type)
        StyleEngineFFI::style_engine_record_element_facts(&element, StyleEngineFFI::ELEMENT_FACTS_ALL);

    // What the replaced content of a form control or a canvas is sized from.
    if ((is<HTML::HTMLTextAreaElement>(element) && (name == HTML::AttributeNames::cols || name == HTML::AttributeNames::rows))
        || (is<HTML::HTMLInputElement>(element) && first_is_one_of(name, HTML::AttributeNames::size, HTML::AttributeNames::type, HTML::AttributeNames::min, HTML::AttributeNames::max, HTML::AttributeNames::step))
        || (is<HTML::HTMLCanvasElement>(element) && (name == HTML::AttributeNames::width || name == HTML::AttributeNames::height)))
        record_element_replaced_content_input(element);
    // A table's border and cellpadding attributes move its cells' border and padding hints.
    if ((name == HTML::AttributeNames::border || name == HTML::AttributeNames::cellpadding) && is<HTML::HTMLTableElement>(element)) {
        element.for_each_in_subtree_of_type<HTML::HTMLTableCellElement>([](auto& cell) {
            republish_presentational_hints(cell);
            return TraversalDecision::Continue;
        });
    }

    // The new value crosses as an atom. Its text is recorded once per distinct value only when a
    // compiled selector for this attribute uses an operator that cannot compare atom identities,
    // or when an attr() can read the name, so the match evaluator reads it without asking the DOM.
    // The same name an arriving attribute publishes, with the same other forms noted alongside it.
    // See `StyleEngine::intern_attribute_name`.
    style_engine->record_element_attribute_change(element, !element.initial_style_features_pending(), name, namespace_uri, new_value);
}

// OPTIMIZATION: A document records its user-agent and user sheets once it knows its mode, which decides which user-agent
//               sheets it takes and how their selectors compile, rather than in its first style update. The render
//               owner takes their rules in beside the parser, compiling the selectors of the user agent rules the
//               process has not compiled yet, so the first style update does not wait on it.
void prepare_non_author_stylesheets(DOM::Document& document)
{
    // NB: A document nothing renders, as DOMParser makes, never styles anything.
    if (!document.navigable())
        return;
    record_non_author_stylesheets(document);
    StyleEngineFFI::style_engine_stream_rule_writes(document.style_computer().style_engine().host());
}

}
