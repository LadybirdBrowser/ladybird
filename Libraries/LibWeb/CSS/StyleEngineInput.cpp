/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Animations/AnimationEffect.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Slottable.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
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
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWeb/SVG/SVGMaskElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>
#include <LibWeb/SVG/SVGSwitchElement.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

static void record_element_inline_style_properties(DOM::Element&);
static void publish_element_replaced_content_input(DOM::Element&, StyleEngine&);

static constexpr StyleNodeID no_style_node;
// Shadow trees get their own scopes with the shadow surface; today everything names the document.
static constexpr TreeScopeID document_tree_scope;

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

// The style scope a node belongs to.
//
// The document is scope zero. A shadow root's scope is numbered once and kept for as long as the
// root belongs to this document, which is what makes an attach and its later detach name the same
// thing - the root's place in the style tree is given up and retaken every time it disconnects, and
// a scope that moved with it would leave every sheet adopted into it attached forever.
TreeScopeID style_engine_tree_scope_for(DOM::Node& document_or_shadow_root)
{
    if (!is<DOM::ShadowRoot>(document_or_shadow_root))
        return document_tree_scope;
    return TreeScopeID { StyleEngineFFI::style_engine_tree_scope_of(document_or_shadow_root.document().style_computer().style_engine().host(), &document_or_shadow_root) };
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

bool StyleEngineFFI::web_css_is_in_style_stabilization_epoch(DOM::Node const* document)
{
    return as<DOM::Document>(*document).is_in_style_stabilization_epoch();
}

// The element-backed pseudo-element an element in its host's shadow tree stands for, as one plus
// its kind, or zero.
static u8 associated_pseudo_kind_plus_one(DOM::Element const& element)
{
    auto pseudo_element = element.associated_shadow_host_pseudo_element();
    return pseudo_element.has_value() ? static_cast<u8>(to_underlying(*pseudo_element) + 1) : 0;
}

u8 StyleEngineFFI::web_css_associated_pseudo_kind_plus_one(DOM::Node const* element)
{
    return associated_pseudo_kind_plus_one(as<DOM::Element>(*element));
}

// An element's hints move when something beside its own attributes that they are mapped from
// moves: the table a cell is under, the <source> an image takes its dimensions from, the body's
// link colours for a link, an input entering or leaving the Image Button state. Publish them again.
void republish_presentational_hints(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;
    StyleComputer::collect_presentational_hint_properties({ element });
    // The hints moved, and so does the style they are cascaded into.
    record_element_declarations_changed(element, ElementDeclarationKind::SvgPresentationAttribute, true, true);
}

// Whether the element has hints to publish that come from beside its own presentational attributes.
static bool element_has_presentational_hints_from_context(DOM::Element const& element)
{
    bool is_body = is<HTML::HTMLBodyElement>(element);
    if (is_body || is<HTML::HTMLInputElement>(element) || element.publishes_presentational_hints_on_arrival() || element.supports_dimension_attributes()
        || (element.namespace_uri() == Namespace::HTML && first_is_one_of(element.local_name(), HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::img))) {
        if (element.publishes_presentational_hints_on_arrival())
            return true;
        // A table cell can take hints from its table's border and cellpadding, and an image from its
        // <picture>'s <source>, without a presentational attribute of its own.
        if (element.namespace_uri() == Namespace::HTML && first_is_one_of(element.local_name(), HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::img))
            return true;
        // The cascade also reads the width and height attributes of an element that supports them.
        if (element.supports_dimension_attributes()
            && (element.has_attribute(HTML::AttributeNames::width) || element.has_attribute(HTML::AttributeNames::height)))
            return true;
        // A body takes its margins from its frame's marginwidth and marginheight.
        if (is_body) {
            if (auto navigable = element.document().navigable(); navigable && navigable->container()
                && (navigable->container()->has_attribute(HTML::AttributeNames::marginwidth) || navigable->container()->has_attribute(HTML::AttributeNames::marginheight)))
                return true;
        }
    }
    // A body's link, vlink and alink attributes are presentational hints on every link, by the
    // link's :link, :visited and :active state.
    return (element.matches_link_pseudo_class() || element.matches_visited_pseudo_class())
        && (element.document().normal_link_color().has_value() || element.document().visited_link_color().has_value() || element.document().active_link_color().has_value());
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
        set_replaced_content_input(style_engine, node, Kind::TextArea, 0, text_area->cols(), text_area->rows());
        return;
    }
    if (auto const* image = as_if<HTML::HTMLImageElement>(element)) {
        set_image_natural_size_input(style_engine, node, *image);
        return;
    }
    if (auto const* embed = as_if<HTML::HTMLEmbedElement>(element)) {
        if (embed->content_navigable())
            set_natural_size_input(style_engine, node, embed->natural_size_of_content_document());
        else
            set_image_natural_size_input(style_engine, node, *embed);
        return;
    }
    if (auto const* object = as_if<HTML::HTMLObjectElement>(element)) {
        // An object representing its content navigable is sized from the SVG document it shows.
        if (object->represents_its_content_navigable())
            set_natural_size_input(style_engine, node, object->natural_size_of_content_document());
        else
            set_image_natural_size_input(style_engine, node, *object);
        return;
    }
    if (auto const* input = as_if<HTML::HTMLInputElement>(element)) {
        // An image button's box is an image box, which no size attribute sizes.
        if (input->type_state() == HTML::HTMLInputElement::TypeAttributeState::ImageButton) {
            set_image_natural_size_input(style_engine, node, *input);
            return;
        }
        if (input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Range) {
            set_replaced_content_input(style_engine, node, Kind::RangeInput, 0, 0);
            return;
        }
        auto kind = Kind::Input;
        switch (input->type_state()) {
        case HTML::HTMLInputElement::TypeAttributeState::Text:
        case HTML::HTMLInputElement::TypeAttributeState::Search:
        case HTML::HTMLInputElement::TypeAttributeState::URL:
        case HTML::HTMLInputElement::TypeAttributeState::Telephone:
        case HTML::HTMLInputElement::TypeAttributeState::Email:
        case HTML::HTMLInputElement::TypeAttributeState::Password:
        case HTML::HTMLInputElement::TypeAttributeState::Number:
            kind = Kind::TextEntryInput;
            break;
        default:
            break;
        }
        auto number_size = input->number_input_size_in_characters();
        set_replaced_content_input(style_engine, node, kind, 0, number_size.value_or(input->size()), number_size.has_value(), input->should_apply_middle_ellipsis(), input->has_date_picker());
        return;
    }
    if (auto const* video = as_if<HTML::HTMLVideoElement>(element)) {
        SizeWithAspectRatio natural_size;
        if (auto size = video->natural_element_size(); size.has_value()) {
            if (size->is_empty())
                natural_size = { 0, 0, {} };
            else
                natural_size = { size->width(), size->height(), size->width() / size->height() };
        }
        set_natural_size_input(style_engine, node, natural_size);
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
        set_replaced_content_input(style_engine, node, Kind::Canvas, 0, canvas->width(), canvas->height());
}

void publish_withheld_element_features(StyleEngine& style_engine, StyleComputer& style_computer, Layout::BegunRead const& read)
{
    auto now_read = style_engine.take_withheld_features_now_read(read);
    if (!now_read.local_link_state && !now_read.validity_state && now_read.attributes.is_empty())
        return;
    struct NameNowRead {
        StyleEngine::WithheldAttributeName name;
        StyleAtomID atom;
    };
    Vector<NameNowRead, 2> names_now_read;
    names_now_read.ensure_capacity(now_read.attributes.size());
    for (auto const& name : now_read.attributes)
        names_now_read.unchecked_append({ name, style_engine.intern_attribute_name(name.local_name, name.namespace_uri) });
    // NB: A name comes to be read once in a document's life, so nothing is kept per element for it. An element whose
    //     initial features still wait reads the names as they are by then.
    for (u32 index = 1, count = StyleEngineFFI::style_engine_element_style_node_slot_count(style_engine.host()); index < count; ++index) {
        auto registered = style_computer.element_for_style_node(StyleNodeID { index });
        if (!registered || !registered->is_connected() || registered->initial_style_features_pending())
            continue;
        auto& element = *registered;
        auto node = element.style_node_id();
        if (now_read.local_link_state && element.matches_local_link_pseudo_class())
            StyleEngineFFI::style_engine_record_element_state_changed(&element, StyleEngineFFI::FfiStateFact::LocalLink, true);
        auto const* html_element = as_if<HTML::HTMLElement>(element);
        if (now_read.validity_state && html_element && (html_element->is_form_associated_element() || is<HTML::HTMLFormElement>(element) || is<HTML::HTMLFieldSetElement>(element)))
            Invalidation::record_validity_states(element);
        for (auto const& [name, atom] : names_now_read) {
            if (auto value = element.get_attribute_ns(name.namespace_uri, name.local_name); value.has_value()) {
                style_engine.record_local_feature_delta({
                    .node = node.value(),
                    .feature_kind = StyleEngineFFI::FfiFeatureKind::Attribute,
                    .name_atom = atom.value(),
                    .new_kind = StyleEngineFFI::FfiFeatureValueKind::Atom,
                    .new_atom = style_engine.intern_attribute_value(atom, *value).value(),
                });
            } else if (StyleEngineFFI::style_engine_row_holds_attribute(style_engine.host(), node.value(), atom.value())) {
                // NB: The row holds a value published before the name was known to be unread, of an attribute removed since.
                style_engine.record_local_feature_delta({
                    .node = node.value(),
                    .feature_kind = StyleEngineFFI::FfiFeatureKind::Attribute,
                    .name_atom = atom.value(),
                    .new_kind = StyleEngineFFI::FfiFeatureValueKind::Absent,
                    .new_atom = 0,
                });
            }
        }
    }
}

DOM::Node const* StyleEngineFFI::web_css_begin_subtree_arrivals(DOM::Node const* document_node)
{
    return hovered_element_of(as<DOM::Document>(*document_node).hovered_node());
}

u8 StyleEngineFFI::web_css_set_style_node_id(DOM::Node const* node, u32 style_node)
{
    if (auto* text = as_if<DOM::Text>(*node)) {
        const_cast<DOM::Text&>(*text).set_style_node_id(StyleNodeID { style_node });
        return 0;
    }
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*node));
    element.set_style_node_id(StyleNodeID { style_node });
    u8 facts = 0;
    if (element.is_size_query_container())
        facts |= SIZE_CONTAINER_IS_QUERIED;
    if (element.style_depends_on_size_container_query())
        facts |= SIZE_CONTAINER_DEPENDENT;
    return facts;
}

DOM::Node const* StyleEngineFFI::web_css_hovered_element(DOM::Node const* document)
{
    return hovered_element_of(as<DOM::Document>(*document).hovered_node());
}

void StyleEngineFFI::web_css_element_arrival_facts(DOM::Node const* element_node, u8 asks, FfiElementArrivalFacts* facts)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    if (asks & ARRIVAL_ASKS_NEEDS_PREPARATION_ONLY) {
        if (element.needs_preparation_for_style_computation())
            facts->answers |= ARRIVAL_ANSWERS_NEEDS_PREPARATION;
        return;
    }
    auto& style_engine = element.document().style_computer().style_engine();
    // OPTIMIZATION: A style attribute whose declarations script changed is written only where something of the engine
    //               reads the attribute, so that the engine reads it as it is. Where nothing does, the engine leaves
    //               the attribute out of the row, and the document writes it for the first style update that
    //               something reads it at (see Document::synchronize_dirty_style_attributes()).
    if (asks & ARRIVAL_ASKS_SYNCHRONIZE_ATTRIBUTES)
        element.synchronize_all_attributes();

    if (asks & ARRIVAL_ASKS_NOTE_LOCAL_LINK_WITHHELD)
        style_engine.note_local_link_state_withheld();
    if (asks & ARRIVAL_ASKS_NOTE_VALIDITY_WITHHELD)
        style_engine.note_validity_state_withheld();
    // NB: libweb_rust works out the other states, see Rust/src/css/element_states.rs.
    auto set = [&](FfiStateFact fact) {
        if (web_css_element_matches_state_fact(&element, to_underlying(fact)))
            facts->states |= static_cast<u64>(1) << to_underlying(fact);
    };
    set(FfiStateFact::Target);
    set(FfiStateFact::PictureInPicture);
    if (asks & ARRIVAL_ASKS_FOCUS_VISIBLE)
        set(FfiStateFact::FocusVisible);
    if (asks & ARRIVAL_ASKS_LOCAL_LINK)
        set(FfiStateFact::LocalLink);
    if (asks & ARRIVAL_ASKS_MEDIA_STATES) {
        for (auto fact : { FfiStateFact::Buffering, FfiStateFact::Muted, FfiStateFact::Paused, FfiStateFact::Playing, FfiStateFact::Seeking, FfiStateFact::Stalled })
            set(fact);
    }

    facts->associated_pseudo_kind_plus_one = associated_pseudo_kind_plus_one(element);
    // NB: Whether scripting is enabled is asked here, as the facts are, rather than across the boundary once more.
    if (element.local_name() == HTML::TagNames::noscript && element.document().is_scripting_enabled())
        facts->answers |= ARRIVAL_ANSWERS_NOSCRIPT_WITHOUT_BOX;
    if (element_has_presentational_hints_from_context(element))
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
        StyleComputer::collect_presentational_hint_properties({ element });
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
        // Inertness, editability and the wheel handler state are inherited from the place the node arrived in.
        node->publish_dom_paint_facts();
        // As is being in the shadow tree of the focused text control.
        if (focused_text_control) {
            if (auto* shadow_root = as_if<DOM::ShadowRoot>(node->root()); shadow_root && shadow_root->host() == focused_text_control)
                DOM::RustFFI::rust_html_publish_is_in_focused_text_control(node.ptr(), true);
        }
    }
}

void StyleEngineFFI::web_css_finish_subtree_arrivals(DOM::Node const* document_node, GC::Ref<DOM::Node> const* roots, size_t root_count, bool took_in)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*document_node));
    // The insertion that connected a subtree marked it for the layout tree build under the identity it did not have
    // yet, so the mark is made here, as the insertion would have made it.
    for (size_t i = 0; i < root_count; ++i) {
        auto const* parent = roots[i]->parent();
        if (parent && (parent->is_html_style_element() || parent->is_svg_style_element()) && !parent->may_have_layout_box())
            continue;
        roots[i]->set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::NodeInsertBefore);
    }
    if (!took_in)
        return;
    // NB: An element shows a highlight only once it has an identity to be named by, which a hidden child can take
    //     without the tree changing.
    document.set_needs_highlight_style_update(PseudoElement::Selection);
    document.set_needs_highlight_style_update(PseudoElement::SearchText);
    document.set_needs_highlight_style_update(PseudoElement::SpellingError);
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
    element.for_each_synthetic_pseudo_element([&](PseudoElement pseudo_element, DOM::SyntheticPseudoElement const&) {
        Layout::RustFFI::render_state_mark_pseudo_element_box(arena->host(), element.style_node_id().value(), Layout::Node::encode_generated_for(pseudo_element), marks);
    });
}

void record_element_assigned_slot_changed(DOM::Element& element, DOM::Element* old_slot)
{
    StyleEngineFFI::style_engine_record_element_assigned_slot_changed(&element, old_slot);
}

Layout::RustFFI::DocumentHost const* style_engine_host_for_identified(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    return style_engine ? style_engine->host() : nullptr;
}

void record_attr_names_read_by_keyframes(DOM::Element& element, Animations::RustFFI::KeyframeSet const* keyframe_set)
{
    auto* style_engine = style_engine_for(element);
    if (!style_engine || !keyframe_set)
        return;
    bool reads_more_attributes = Animations::RustFFI::animations_note_attr_names_read_by_keyframe_set(style_engine->host(), keyframe_set);
    // NB: An effect is sampled against what the engine holds as a read begins, so the attributes go over
    //     now. Only a script's keyframes get here with a new name, between reads: the keyframes of a CSS
    //     animation were noted as their rule was published.
    if (reads_more_attributes)
        style_engine->flush();
}

void record_element_emptiness_changed(DOM::Element& element, DOM::Node const& changing_child, bool counted_before, bool counts_after)
{
    if (counted_before == counts_after || element.style_node_id() == no_style_node)
        return;
    // The engine reads an element's element children from its tree, so what it holds here is whether the element has
    // text: an element child that comes or goes beside the text leaves it as it is.
    for (GC::Ptr<DOM::Node const> child = element.first_child(); child; child = child->next_sibling()) {
        if (GC::Ptr<DOM::Text const> text = as_if<DOM::Text>(*child); text && child.ptr() != &changing_child && !text->data().is_empty())
            return;
    }
    StyleEngineFFI::style_engine_record_element_emptiness(&element, !counts_after);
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
bool record_element_presentational_hint_properties(DOM::Element& element, ReadonlySpan<PresentationalHint> hints)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return false;
    // NB: The SvgPresentationAttribute kind is the one whose declarations the engine takes as
    //     current: every element's hints are published where they move.
    style_engine->set_element_presentational_hint_properties(element.style_node_id(), StyleEngineFFI::FfiElementDeclarationKind::SvgPresentationAttribute, hints);
    return true;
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

static StyleScope& style_scope_of(DOM::Node const* document_or_shadow_root)
{
    auto& node = const_cast<DOM::Node&>(*document_or_shadow_root);
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(node))
        return shadow_root->style_scope();
    return node.document().style_scope();
}

static StyleSheetState& state_of(void const* companion)
{
    return const_cast<StyleSheetState&>(*static_cast<StyleSheetState const*>(companion));
}

void StyleEngineFFI::web_css_flush_deferred_style_change_event(DOM::Node const* document)
{
    document_of(document).flush_deferred_style_change_event();
}

void const* StyleEngineFFI::web_css_style_engine_host(DOM::Node const* document)
{
    return document_of(document).style_computer().style_engine().host();
}

void StyleEngineFFI::web_css_lend_media_environment(DOM::Node const* document, void* context, void (*call)(void*, Parser::ValueParserFFI::FfiMediaEnvironment))
{
    MediaEnvironmentSnapshot environment { document_of(document) };
    call(context, environment.ffi_environment());
}

void StyleEngineFFI::web_css_take_in_pending_style_arrivals(DOM::Node const* document_node)
{
    auto& document = document_of(document_node);
    style_engine_take_in_pending_style_arrivals(document.style_computer().style_engine().host(), &document, Layout::ForcedReadScope { document });
}

void StyleEngineFFI::web_css_note_css_transitions_may_observe_style_changes(DOM::Node const* document)
{
    document_of(document).style_computer().style_engine().note_css_transitions_may_observe_style_changes();
}

bool StyleEngineFFI::web_css_streams_rule_writes(DOM::Node const* document_node)
{
    auto& document = document_of(document_node);
    return document.navigable() && !document.has_completed_style_update();
}

void StyleEngineFFI::web_css_sheet_lend_share_base_url(void const* companion, DOM::Node const* document_node, void* context, void (*call)(void*, ReadonlySpan<u8>))
{
    auto& document = document_of(document_node);
    auto base_url = state_of(companion).style_resource_base_url().value_or(document.base_url()).serialize();
    call(context, base_url.bytes());
}

void StyleEngineFFI::web_css_sheet_evaluate_media_queries(void const* companion, DOM::Node const* document)
{
    state_of(companion).evaluate_media_queries(document_of(document));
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

void StyleEngineFFI::web_css_scope_publish_cascade_layer_order(DOM::Node const* scope, void const* pending_attachment)
{
    style_scope_of(scope).publish_cascade_layer_order(pending_attachment ? &state_of(pending_attachment) : nullptr);
}

void const* StyleEngineFFI::web_css_scope_following_sheet(DOM::Node const* scope, void const* companion)
{
    return native_of(style_scope_of(scope).following_sheet(state_of(companion)));
}

void StyleEngineFFI::web_css_scope_invalidate_counter_style_cache(DOM::Node const* scope)
{
    style_scope_of(scope).invalidate_counter_style_cache();
}

// Has the process keep the rules of `sheet`, a user agent sheet, where it does not yet.
void publish_user_agent_sheet(StyleSheetState const& sheet, DOM::Document const& document)
{
    StyleEngineFFI::rust_sheet_publish_user_agent_sheet(native_of(&sheet), &document);
}

// The sheet a rule's compiled rules belong to. An imported sheet's rules cascade in the importing
// sheet's program, so the handle to compile into is the outermost sheet's. A constructed sheet is
// always its own engine sheet: its ids are held per adopting document, so its raw id member being 0
// does not mean its rules live in another sheet's program.
static StyleSheetState* owning_compiled_sheet(StyleSheetState* sheet)
{
    while (sheet && !sheet->constructed() && sheet->style_engine_sheet_id() == 0) {
        auto* owner = sheet->owner_import();
        if (!owner)
            return nullptr;
        sheet = owner->parent_style_sheet();
    }
    return sheet;
}

static StyleSheetState* owning_compiled_sheet(CSSRule& rule)
{
    return owning_compiled_sheet(rule.parent_style_sheet());
}

void flush_deferred_style_change_events_for_rule(CSSRule& rule)
{
    auto* sheet = owning_compiled_sheet(rule);
    if (!sheet)
        return;
    // NB: Every other sheet than a constructed one has exactly one owning document.
    if (sheet->constructed()) {
        StyleEngineFFI::rust_sheet_flush_deferred_style_change_events(native_of(sheet));
        return;
    }
    if (auto document = sheet->owning_document())
        document->flush_deferred_style_change_event();
}

bool stop_sharing_compiled_style_sheet(StyleSheetState& sheet)
{
    return sheet.shares_compiled_style_sheet() && StyleEngineFFI::rust_sheet_stop_sharing_compiled_style_sheet(native_of(&sheet));
}

void record_style_rule_inserted(CSSRule& rule)
{
    if (auto* source_sheet = rule.parent_style_sheet())
        record_style_rule_inserted(rule.native_rule(), *source_sheet);
}

void record_style_rule_inserted(RustRule const& rule, StyleSheetState& source_sheet)
{
    StyleEngineFFI::rust_sheet_record_rule_inserted(native_of(owning_compiled_sheet(&source_sheet)), rule.handle(), 0);
}

void record_imported_style_sheet_loaded(u64 import_rule_identity, StyleSheetState& source_sheet)
{
    StyleEngineFFI::rust_sheet_record_rule_inserted(native_of(owning_compiled_sheet(&source_sheet)), nullptr, import_rule_identity);
}

// The sheet is named rather than asked for, because removing a rule from its list detaches it: by
// the time this runs the rule no longer knows where it was.
void record_style_rule_removed(CSSRule& rule)
{
    if (auto* sheet = owning_compiled_sheet(rule))
        record_style_rule_removed(*sheet, rule.native_rule());
}

void record_style_rule_removed(StyleSheetState& sheet_it_left, RustRule const& rule, StyleSheetState const* detached_import)
{
    // An imported sheet's rules were compiled into the sheet that imports it.
    StyleEngineFFI::rust_sheet_record_rule_removed(native_of(&sheet_it_left), native_of(owning_compiled_sheet(&sheet_it_left)), rule.handle(), native_of(detached_import));
}

void record_style_rule_selector_changed(CSSStyleRule& rule)
{
    StyleEngineFFI::rust_sheet_record_rule_selector_changed(native_of(owning_compiled_sheet(rule)), rule.native_rule().handle());
}

void record_style_rule_declarations_changed(CSSRule& rule)
{
    if (auto* sheet = rule.parent_style_sheet())
        record_style_rule_declarations_changed(rule.native_rule(), *sheet);
}

void record_style_rule_declarations_changed(RustRule const& rule, StyleSheetState& source_sheet)
{
    StyleEngineFFI::rust_sheet_record_rule_declarations_changed(native_of(owning_compiled_sheet(&source_sheet)), rule.handle());
}

void record_stylesheet_rules_replaced(StyleSheetState& sheet)
{
    StyleEngineFFI::rust_sheet_record_rules_replaced(native_of(&sheet));
}

void record_stylesheet_attached(StyleSheetState& sheet, DOM::Node& document_or_shadow_root, StyleSheetState* before)
{
    auto is_in_import_graph = sheet.owner_import() || sheet.parent_style_sheet() || !sheet.import_rules().is_empty();
    StyleEngineFFI::rust_sheet_record_attached(native_of(&sheet), &document_or_shadow_root, native_of(before), is_in_import_graph);
}

// The key the document's user-agent and user sheets are collected under: its mode, whether it holds MathML or SVG, its
// kind, and its user sheet, which is rebuilt rather than edited.
static StyleEngineFFI::FfiNonAuthorSheetsKey non_author_style_sheets_key(DOM::Document& document)
{
    auto& style_scope = document.style_scope();
    style_scope.build_user_style_sheet_if_needed();
    return {
        .in_quirks_mode = document.in_quirks_mode(),
        .needs_mathml_and_svg_user_agent_style_sheets = document.needs_mathml_and_svg_user_agent_style_sheets(),
        .is_html_document = document.document_type() == DOM::Document::Type::HTML,
        .user_style_sheet = style_scope.m_user_style_sheet ? style_scope.m_user_style_sheet->native_sheet().identity() : 0,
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
        for (auto const& sheet : document.style_scope().style_sheets()) {
            if (sheet->style_engine_sheet_id() != 0)
                return sheet->style_engine_sheet_id().value();
        }
        return 0;
    });
}

void record_stylesheet_rule_conditions(StyleSheetState& sheet)
{
    if (auto* engine_sheet = owning_compiled_sheet(&sheet))
        StyleEngineFFI::rust_sheet_record_rule_conditions(native_of(engine_sheet), nullptr, false);
}

void record_stylesheet_rule_conditions(StyleSheetState& sheet, DOM::Document& document, GatesNonAuthorSheet gates_non_author_sheet)
{
    if (auto* engine_sheet = sheet.owner_import() ? owning_compiled_sheet(&sheet) : &sheet)
        StyleEngineFFI::rust_sheet_record_rule_conditions(native_of(engine_sheet), &document, gates_non_author_sheet == GatesNonAuthorSheet::Yes);
}

void record_stylesheet_conditions(StyleSheetState& sheet, DOM::Node& document_or_shadow_root, bool conditions_hold)
{
    document_or_shadow_root.document().flush_deferred_style_change_event();
    StyleEngineFFI::rust_sheet_record_conditions(native_of(owning_compiled_sheet(&sheet)), native_of(&sheet), &document_or_shadow_root, conditions_hold);
}

void record_stylesheet_conditions_for_owners(StyleSheetState& sheet, bool conditions_hold)
{
    if (auto document = sheet.owning_document())
        document->flush_deferred_style_change_event();
    StyleEngineFFI::rust_sheet_record_conditions_for_owners(native_of(owning_compiled_sheet(&sheet)), native_of(&sheet), conditions_hold);
}

void record_stylesheet_detached(StyleSheetState& sheet, DOM::Node& document_or_shadow_root)
{
    StyleEngineFFI::rust_sheet_record_detached(native_of(&sheet), &document_or_shadow_root);
}

bool element_validity_is_withheld(DOM::Element& element)
{
    auto* style_engine = style_engine_for(element);
    if (!style_engine || !style_engine->validity_is_known_untested())
        return false;
    style_engine->note_validity_state_withheld();
    return true;
}

bool can_record_element_state_change(DOM::Element& element)
{
    // A state an element waiting in a display:none subtree takes matters where a `:has()` argument may reach the
    // element by a state, for style_engine_record_element_state_changed() to release the children waiting with it.
    if (element.style_node_id() == no_style_node)
        return StyleEngineFFI::style_engine_waiting_element_state_change_matters(&element);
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

void move_style_hover(DOM::Document& document, GC::Ptr<DOM::Node> node)
{
    if (!document.layout_node_arena_if_created())
        return;
    auto const* element = hovered_element_of(node.ptr());
    Optional<StyleNodeID> target;
    if (element && element->style_node_id() != no_style_node)
        target = element->style_node_id();
    document.style_computer().style_engine().record_hover(target);
}

void record_element_id_changed(DOM::Element& element, Optional<Utf16FlyString> const& new_value)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine) {
        if (new_value.has_value())
            StyleEngineFFI::style_engine_record_waiting_element_name_changed(&element, new_value->raw_identity(), false);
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
