/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/QuickSort.h>
#include <LibGC/RootHashTable.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Animations/AnimationEffect.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Invalidation/LanguageInvalidator.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/SelectorMatching.h>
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
#include <LibWeb/HTML/CustomElements/CustomStateSet.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLFrameSetElement.h>
#include <LibWeb/HTML/HTMLHeadingElement.h>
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
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/MathML/TagNames.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWeb/SVG/SVGMaskElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>
#include <LibWeb/SVG/SVGSwitchElement.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

static void record_element_heading_level(DOM::Element&);

static void record_element_inline_style_properties(DOM::Element&);
static void record_heading_levels_in_subtree(DOM::Element&);
static Optional<StyleEngineFFI::FfiStateFact> state_fact_for(PseudoClass);
static u32 element_construction_facts(DOM::Element const&);
static u32 element_style_adjustment_facts(DOM::Element const&);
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

// A relation is only nameable if the element on its other end already has an identity. Naming a
// node the engine has never seen would be worse than naming none: it would assert on a relation
// column that was never allocated.
static StyleNodeID identity_of(GC::Ptr<DOM::Element> element)
{
    if (!element)
        return no_style_node;
    return element->style_node_id();
}

// The identity of the slot the element is assigned to, or none.
static StyleNodeID assigned_slot_identity_of(DOM::Element const& element)
{
    return identity_of(element.assigned_slot_in_core());
}

// A shadow root's identity, minted on first use.
//
// The root is not an element and gets no style, but it is the parent its children's relations name.
// Giving it a real identity is what keeps a shadow tree inside the same relation columns as the
// document tree: a child combinator still stops at the root, and the subtree a `:host()` rule
// reaches is a subtree the engine can enumerate rather than a boundary it has to widen past.
static TreeScopeID tree_scope_of(DOM::Node&);

static StyleNodeID identity_of_shadow_root(DOM::ShadowRoot& shadow_root, StyleEngine& style_engine)
{
    return StyleNodeID { StyleEngineFFI::style_engine_identify_shadow_root(style_engine.host(), &shadow_root) };
}

// A child taking its place in a shadow root's DOM child sequence needs the root's identity, since the sequence is named
// by the root. A root that has none yet is named here rather than leaving the child linked under nothing.
static void ensure_dom_order_parent_identity(DOM::Node* parent, StyleEngine& style_engine)
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(parent); shadow_root && shadow_root->style_node_id() == no_style_node)
        (void)identity_of_shadow_root(*shadow_root, style_engine);
}

// The style scope a node belongs to.
//
// The document is scope zero. A shadow root's scope is numbered once and kept for as long as the
// root belongs to this document, which is what makes an attach and its later detach name the same
// thing - the root's place in the style tree is given up and retaken every time it disconnects, and
// a scope that moved with it would leave every sheet adopted into it attached forever.
static TreeScopeID tree_scope_of(DOM::Node& document_or_shadow_root)
{
    if (!is<DOM::ShadowRoot>(document_or_shadow_root))
        return document_tree_scope;
    return TreeScopeID { StyleEngineFFI::style_engine_tree_scope_of(document_or_shadow_root.document().style_computer().style_engine().host(), &document_or_shadow_root) };
}

template<typename Callback>
static void for_each_shadow_including_inclusive_descendant_with_scope(DOM::Node& node, TreeScopeID tree_scope, Callback& callback)
{
    callback(node, tree_scope);

    if (auto* element = as_if<DOM::Element>(node); element && element->shadow_root()) {
        auto& shadow_root = *element->shadow_root();
        auto shadow_scope = tree_scope_of(shadow_root);
        for_each_shadow_including_inclusive_descendant_with_scope(shadow_root, shadow_scope, callback);
    }

    for (auto* child = node.first_child(); child; child = child->next_sibling())
        for_each_shadow_including_inclusive_descendant_with_scope(*child, tree_scope, callback);
}

TreeScopeID style_engine_tree_scope_for(DOM::Node& document_or_shadow_root)
{
    return tree_scope_of(document_or_shadow_root);
}

// A shadow root is the style-tree parent of its top-level children, and takes its identity and its link to its host as
// they name it. The engine reads every other relation of an element from the DOM itself.
static void identify_style_tree_parent_of(DOM::Element& element, StyleEngine& style_engine)
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(element.parent()))
        (void)identity_of_shadow_root(*shadow_root, style_engine);
}

static void record_feature(
    DOM::Element&,
    StyleEngineFFI::FfiFeatureKind,
    StyleAtomID name_atom,
    StyleEngineFFI::FfiFeatureValueKind new_kind,
    StyleAtomID new_atom);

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

// The questions about an element that elements of its name answer differently.
enum class ElementOpenFacts : u16 {
    None = 0,
    Input = 1 << 0,
    Audio = 1 << 1,
    SvgRoot = 1 << 2,
    SvgSymbol = 1 << 3,
    SvgElement = 1 << 4,
    Body = 1 << 5,
    Heading = 1 << 6,
    ReplacedContent = 1 << 7,
    OwnDirectionality = 1 << 8,
    PresentationalHints = 1 << 9,
};
AK_ENUM_BITWISE_OPERATORS(ElementOpenFacts);

static ElementOpenFacts element_open_facts(DOM::Element const&);
static u32 open_style_adjustment_facts(DOM::Element const&, ElementOpenFacts);
static u32 open_construction_facts(DOM::Element const&, ElementOpenFacts, bool is_in_user_agent_shadow_tree);

bool StyleEngineFFI::web_css_is_in_style_stabilization_epoch(DOM::Node const* document)
{
    return as<DOM::Document>(*document).is_in_style_stabilization_epoch();
}

static bool is_noscript_without_box(DOM::Element const& element)
{
    return element.local_name() == HTML::TagNames::noscript && element.document().is_scripting_enabled();
}

// The box the element asks layout for.
CSS::ElementBoxKind box_kind_for_layout(DOM::Element const& element)
{
    if (is_noscript_without_box(element))
        return CSS::ElementBoxKind::NoBox;
    return static_cast<CSS::ElementBoxKind>(DOM::RustFFI::rust_dom_element_box_kind(&element));
}

// The element-backed pseudo-element an element in its host's shadow tree stands for, as one plus
// its kind, or zero.
static u8 associated_pseudo_kind_plus_one(DOM::Element const& element)
{
    auto pseudo_element = element.associated_shadow_host_pseudo_element();
    return pseudo_element.has_value() ? static_cast<u8>(to_underlying(*pseudo_element) + 1) : 0;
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
static bool element_has_presentational_hints_from_context(DOM::Element const& element, ElementOpenFacts open_facts, SelectorMatching::ElementStateQuestions state_questions)
{
    if (has_flag(open_facts, ElementOpenFacts::PresentationalHints)) {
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
        if (is<HTML::HTMLBodyElement>(element)) {
            if (auto navigable = element.document().navigable(); navigable && navigable->container()
                && (navigable->container()->has_attribute(HTML::AttributeNames::marginwidth) || navigable->container()->has_attribute(HTML::AttributeNames::marginheight)))
                return true;
        }
    }
    // A body's link, vlink and alink attributes are presentational hints on every link, by the
    // link's :link, :visited and :active state.
    return has_flag(state_questions, SelectorMatching::ElementStateQuestions::Link)
        && (element.matches_link_pseudo_class() || element.matches_visited_pseudo_class())
        && (element.document().normal_link_color().has_value() || element.document().visited_link_color().has_value() || element.document().active_link_color().has_value());
}

// The element facts the style computation's box-type transformation and element style adjustments
// read of the DOM. Mirrors Rust `element_adjustment_fact`, but for the facts that an element's class
// decides, which Rust/src/dom/element_kind_facts.rs holds.
enum ElementStyleAdjustmentFact : u32 {
    DisallowDisplayContents = 1 << 2,
    RewriteInlineFlow = 1 << 3,
    CheckInputLineHeight = 1 << 6,
    HideAudioWithoutControls = 1 << 7,
    ForcePositionStatic = 1 << 9,
    ForceSymbolDisplayInline = 1 << 10,
    IsDocumentElement = 1 << 16,
    HasAnimations = 1 << 17,
    // The element stands for an element-reference pseudo-element of its shadow host, whose style
    // it takes.
    IsShadowHostPseudoElement = 1 << 19,
    // Whether the element is rendered in the top layer. Unlike the facts of its class it moves during
    // the element's lifetime, and every move is recorded where the element's flag is set.
    RenderedInTopLayer = 1 << 29,
};
// What a layout row records about the element it is built for at the moment it is allocated, published so that the
// tree build can read it out of the mirror rather than off the DOM node. Mirrors Rust `element_construction_fact`, but
// for the facts that an element's class decides, which Rust/src/dom/element_kind_facts.rs holds.
enum ElementConstructionFact : u32 {
    IsInUserAgentShadowTree = 1 << 2,
    UsesButtonLayout = 1 << 3,
    IsEditingHost = 1 << 4,
    IsBody = 1 << 5,
    // This is also an ElementStyleAdjustmentFact bit. A row is built out of this word alone, so it is published into
    // both rather than read across two.
    ConstructedAsDocumentElement = 1 << 6,
    IsSvgResourceElement = 1 << 7,
    IsTextInputInnerEditor = 1 << 13,
    IsTextField = 1 << 15,
};

static ElementOpenFacts element_open_facts(DOM::Element const& element)
{
    bool is_html_element = element.namespace_uri() == Namespace::HTML;
    bool is_svg_element = element.namespace_uri() == Namespace::SVG;
    auto const& local_name = element.local_name();
    auto facts = ElementOpenFacts::None;
    auto set = [&](bool condition, ElementOpenFacts fact) {
        if (condition)
            facts |= fact;
    };
    auto is_input = is<HTML::HTMLInputElement>(element);
    auto is_body = is<HTML::HTMLBodyElement>(element);
    set(is_input, ElementOpenFacts::Input);
    set(is_html_element && local_name == HTML::TagNames::audio, ElementOpenFacts::Audio);
    set(is_svg_element && local_name == "svg"sv, ElementOpenFacts::SvgRoot);
    set(is_svg_element && local_name == "symbol"sv, ElementOpenFacts::SvgSymbol);
    set(is<SVG::SVGElement>(element), ElementOpenFacts::SvgElement);
    set(is_body || is<HTML::HTMLFrameSetElement>(element), ElementOpenFacts::Body);
    set(is<HTML::HTMLHeadingElement>(element), ElementOpenFacts::Heading);
    set(is_input || is<HTML::HTMLTextAreaElement>(element) || is<HTML::HTMLImageElement>(element) || is<HTML::HTMLObjectElement>(element) || is<HTML::HTMLEmbedElement>(element) || is<HTML::HTMLVideoElement>(element)
            || is<SVG::SVGImageElement>(element) || is<HTML::HTMLCanvasElement>(element),
        ElementOpenFacts::ReplacedContent);
    set(is_input || local_name == HTML::TagNames::bdi, ElementOpenFacts::OwnDirectionality);
    set(is_body || is_input || element.publishes_presentational_hints_on_arrival() || element.supports_dimension_attributes()
            || (is_html_element && first_is_one_of(local_name, HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::img)),
        ElementOpenFacts::PresentationalHints);
    return facts;
}

// The box-type adjustment facts that hang on the element itself or on where it stands.
static u32 open_box_type_adjustment_facts(DOM::Element const& element, ElementOpenFacts open_facts)
{
    u32 facts = 0;
    auto set = [&](bool condition, ElementStyleAdjustmentFact fact) {
        if (condition)
            facts |= fact;
    };

    if (has_flag(open_facts, ElementOpenFacts::Input)) {
        auto const& input = static_cast<HTML::HTMLInputElement const&>(element);
        bool input_allows_adjustment = !first_is_one_of(
            input.type_state(),
            HTML::HTMLInputElement::TypeAttributeState::Hidden,
            HTML::HTMLInputElement::TypeAttributeState::SubmitButton,
            HTML::HTMLInputElement::TypeAttributeState::Button,
            HTML::HTMLInputElement::TypeAttributeState::ResetButton,
            HTML::HTMLInputElement::TypeAttributeState::ImageButton,
            HTML::HTMLInputElement::TypeAttributeState::Checkbox,
            HTML::HTMLInputElement::TypeAttributeState::RadioButton);
        set(input_allows_adjustment, ElementStyleAdjustmentFact::DisallowDisplayContents);
        set(input_allows_adjustment, ElementStyleAdjustmentFact::RewriteInlineFlow);
        set(input_allows_adjustment && input.is_single_line(), ElementStyleAdjustmentFact::CheckInputLineHeight);
    }

    if (has_flag(open_facts, ElementOpenFacts::SvgRoot)) {
        bool is_outermost_svg_element = true;
        for (auto ancestor = element.parent_element(); ancestor; ancestor = ancestor->parent_element()) {
            if (ancestor->namespace_uri() == Namespace::SVG && ancestor->local_name() == "foreignObject"sv)
                break;
            if (ancestor->namespace_uri() == Namespace::SVG && ancestor->local_name() == "svg"sv) {
                is_outermost_svg_element = false;
                break;
            }
        }
        set(!is_outermost_svg_element, ElementStyleAdjustmentFact::ForcePositionStatic);

        // https://drafts.csswg.org/css-display-3/#unbox-svg
        // - An svg element that has CSS box layout (this includes all svg whose parent is an HTML element, as well as
        //   document root elements):
        //     display: contents computes to display: none.
        set(is_outermost_svg_element, ElementStyleAdjustmentFact::DisallowDisplayContents);
    }

    if (has_flag(open_facts, ElementOpenFacts::SvgSymbol)) {
        if (auto* shadow_root = as_if<DOM::ShadowRoot>(element.parent())) {
            if (auto* host = shadow_root->host())
                set(host->namespace_uri() == Namespace::SVG && host->local_name() == "use"sv, ElementStyleAdjustmentFact::ForceSymbolDisplayInline);
        }
    }

    set(has_flag(open_facts, ElementOpenFacts::Audio) && !element.has_attribute(HTML::AttributeNames::controls), ElementStyleAdjustmentFact::HideAudioWithoutControls);
    set(element.is_document_element(), ElementStyleAdjustmentFact::IsDocumentElement);
    return facts;
}

u32 element_box_type_adjustment_facts(DOM::Element const& element)
{
    return DOM::RustFFI::rust_dom_element_kind_facts(&element).box_type_adjustment_facts | open_box_type_adjustment_facts(element, element_open_facts(element));
}

// The construction facts that hang on the element itself or on where it stands.
static u32 open_construction_facts(DOM::Element const& element, ElementOpenFacts open_facts, bool is_in_user_agent_shadow_tree)
{
    u32 facts = 0;
    auto set = [&](bool condition, ElementConstructionFact fact) {
        if (condition)
            facts |= fact;
    };
    set(is_in_user_agent_shadow_tree, ElementConstructionFact::IsInUserAgentShadowTree);
    set(has_flag(open_facts, ElementOpenFacts::Input) && static_cast<HTML::HTMLInputElement const&>(element).uses_button_layout(), ElementConstructionFact::UsesButtonLayout);
    set(has_flag(open_facts, ElementOpenFacts::Input) && static_cast<HTML::HTMLInputElement const&>(element).has_selectable_text(), ElementConstructionFact::IsTextField);
    set(element.may_be_editable_or_editing_host() && element.is_editing_host(), ElementConstructionFact::IsEditingHost);
    // NB: The document's body is found by walking its html element's children, which only these elements need to do.
    set(has_flag(open_facts, ElementOpenFacts::Body) && &element == element.document().body(), ElementConstructionFact::IsBody);
    set(element.is_document_element(), ElementConstructionFact::ConstructedAsDocumentElement);
    set(has_flag(open_facts, ElementOpenFacts::SvgElement) && static_cast<SVG::SVGElement const&>(element).is_resource_element(), ElementConstructionFact::IsSvgResourceElement);
    set(is_in_user_agent_shadow_tree && HTML::HTMLInputElement::is_inner_editor_of_text_input(element), ElementConstructionFact::IsTextInputInnerEditor);
    return facts;
}

static u32 element_construction_facts(DOM::Element const& element)
{
    auto shadow_root = element.containing_shadow_root();
    return DOM::RustFFI::rust_dom_element_kind_facts(&element).construction_facts | open_construction_facts(element, element_open_facts(element), shadow_root && shadow_root->is_user_agent_internal());
}

// The style adjustment facts that hang on the element itself or on where it stands.
static u32 open_style_adjustment_facts(DOM::Element const& element, ElementOpenFacts open_facts)
{
    auto facts = open_box_type_adjustment_facts(element, open_facts);
    auto set = [&](bool condition, ElementStyleAdjustmentFact fact) {
        if (condition)
            facts |= fact;
    };
    // Admission facts do not participate in box transformations.
    // An animation the element is associated with composes into its style once it is relevant,
    // which its timeline can make it after the element's arrival.
    set(element.has_associated_animations(), ElementStyleAdjustmentFact::HasAnimations);
    set(element.associated_shadow_host_pseudo_element().has_value(), ElementStyleAdjustmentFact::IsShadowHostPseudoElement);
    set(element.rendered_in_top_layer(), ElementStyleAdjustmentFact::RenderedInTopLayer);
    return facts;
}

static u32 element_style_adjustment_facts(DOM::Element const& element)
{
    return DOM::RustFFI::rust_dom_element_kind_facts(&element).adjustment_facts | open_style_adjustment_facts(element, element_open_facts(element));
}

void record_element_adjustment_facts(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;
    StyleEngineFFI::style_engine_set_element_adjustment_facts(style_engine->host(), element.style_node_id(), element_style_adjustment_facts(element));
    StyleEngineFFI::style_engine_set_element_construction_facts(style_engine->host(), element.style_node_id(), element_construction_facts(element));
    StyleEngineFFI::style_engine_set_element_box_kind(style_engine->host(), element.style_node_id(), to_underlying(box_kind_for_layout(element)));
    auto pseudo_kind_plus_one = associated_pseudo_kind_plus_one(element);
    StyleEngineFFI::style_engine_set_element_backing_pseudo_kind(style_engine->host(), element.style_node_id(), pseudo_kind_plus_one);
}

void record_element_animations_changed(DOM::Element& element)
{
    record_element_adjustment_facts(element);
}

void record_element_box_kind(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;
    StyleEngineFFI::style_engine_set_element_box_kind(style_engine->host(), element.style_node_id(), to_underlying(box_kind_for_layout(element)));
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
        set_replaced_content_input(style_engine, node, kind, 0, number_size.value_or(input->size()), number_size.has_value(), input->should_apply_middle_ellipsis());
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

void record_element_construction_facts(DOM::Element& element)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;
    StyleEngineFFI::style_engine_set_element_construction_facts(style_engine->host(), element.style_node_id(), element_construction_facts(element));
}

void publish_withheld_element_features(StyleEngine& style_engine, StyleComputer& style_computer, Layout::BegunRead const& read)
{
    auto now_read = style_engine.take_withheld_features_now_read(read);
    if (!now_read.local_link_state && !now_read.validity_state && now_read.attributes.is_empty())
        return;
    auto local_link = state_fact_for(PseudoClass::LocalLink);
    VERIFY(local_link.has_value());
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
            style_engine.record_state_delta({ .node = node.value(), .fact = *local_link, .new_value = true });
        if (now_read.validity_state && SelectorMatching::element_can_have_validity(element))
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

DOM::Node const* StyleEngineFFI::web_css_begin_subtree_arrivals(DOM::Node const* document_node, GC::Ref<DOM::Node> const* elements, size_t count, bool publishes)
{
    // NB: An arrival reads its language through its parent, which may arrive after it, and whose answer an earlier read
    //     left cached from where the subtree stood.
    for (size_t i = 0; i < count; ++i) {
        if (auto* element = as_if<DOM::Element>(*elements[i]))
            element->invalidate_lang_value();
    }
    if (!publishes)
        return nullptr;
    auto const& document = as<DOM::Document>(*document_node);
    // The elements `:focus-within` holds on are marked one walk up from the focused area, which nothing moves while the
    // publication lives, and an element asks its mark rather than walking the chain.
    DOM::Element::set_marks_on_focus_within_chain(document, true);
    return hovered_element_of(document.hovered_node());
}

u8 StyleEngineFFI::web_css_set_element_style_node_id(DOM::Node const* element_node, u32 style_node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    element.set_style_node_id(StyleNodeID { style_node });
    u8 facts = 0;
    if (element.is_size_query_container())
        facts |= SIZE_CONTAINER_IS_QUERIED;
    if (element.style_depends_on_size_container_query())
        facts |= SIZE_CONTAINER_DEPENDENT;
    return facts;
}

void StyleEngineFFI::web_css_element_arrival_facts(DOM::Node const* element_node, u8 asks, FfiElementArrivalFacts* facts, void (*push_custom_state)(void*, size_t), void* context)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    if (asks & ARRIVAL_ASKS_NEEDS_PREPARATION_ONLY) {
        if (element.needs_preparation_for_style_computation())
            facts->answers |= ARRIVAL_ANSWERS_NEEDS_PREPARATION;
        return;
    }
    auto& style_engine = element.document().style_computer().style_engine();
    if (auto states = element.custom_state_set()) {
        states->for_each_state([&](Utf16FlyString const& state) {
            push_custom_state(context, state.raw_identity());
        });
    }
    // OPTIMIZATION: A style attribute whose declarations script changed is written only where something of the engine
    //               reads the attribute, so that the engine reads it as it is. Where nothing does, the engine leaves
    //               the attribute out of the row, and the document writes it for the first style update that
    //               something reads it at (see Document::synchronize_dirty_style_attributes()).
    if (asks & ARRIVAL_ASKS_SYNCHRONIZE_ATTRIBUTES)
        element.synchronize_all_attributes();

    auto open_facts = element_open_facts(element);
    auto state_questions = SelectorMatching::element_state_questions(element);
    auto ask_local_link = SelectorMatching::AskLocalLink::Yes;
    if (has_flag(state_questions, SelectorMatching::ElementStateQuestions::Link) && element.matches_link_pseudo_class() && (asks & ARRIVAL_ASKS_LOCAL_LINK_IS_KNOWN_UNTESTED)) {
        ask_local_link = SelectorMatching::AskLocalLink::No;
        style_engine.note_local_link_state_withheld();
    }
    auto ask_validity = SelectorMatching::AskValidity::Yes;
    // A custom element's definition can make it a control, whatever its name settles.
    if ((has_flag(state_questions, SelectorMatching::ElementStateQuestions::Control) || element.has_custom_element_definition())
        && SelectorMatching::element_can_have_validity(element) && (asks & ARRIVAL_ASKS_VALIDITY_IS_KNOWN_UNTESTED)) {
        ask_validity = SelectorMatching::AskValidity::No;
        style_engine.note_validity_state_withheld();
    }
    SelectorMatching::element_states(element, state_questions, ask_local_link, ask_validity).for_each_set([&](PseudoClass pseudo_class) {
        if (auto fact = state_fact_for(pseudo_class); fact.has_value())
            facts->states |= static_cast<u64>(1) << to_underlying(*fact);
    });

    // The tag is computed afresh. One cached where the element used to be says nothing about where it arrives, as a
    // subtree that moves while detached is never reached by the walk a `lang` change runs.
    if (asks & ARRIVAL_ASKS_PARENT_LANGUAGE) {
        auto& parent = *element.parent_or_shadow_host_element();
        parent.invalidate_lang_value();
        if (auto language = parent.lang_view(); language.has_value()) {
            facts->parent_language = ffi_utf16_view(*language);
            facts->answers |= ARRIVAL_ANSWERS_PARENT_LANGUAGE;
        }
    }
    if (asks & ARRIVAL_ASKS_OWN_LANGUAGE) {
        element.invalidate_lang_value();
        if (auto language = element.lang_view(); language.has_value()) {
            facts->own_language = ffi_utf16_view(*language);
            facts->answers |= ARRIVAL_ANSWERS_OWN_LANGUAGE;
        }
    }

    facts->associated_pseudo_kind_plus_one = associated_pseudo_kind_plus_one(element);
    facts->open_adjustment_facts = open_style_adjustment_facts(element, open_facts);
    facts->open_construction_facts = open_construction_facts(element, open_facts, asks & ARRIVAL_ASKS_IS_IN_USER_AGENT_SHADOW_TREE);
    if (is_noscript_without_box(element))
        facts->answers |= ARRIVAL_ANSWERS_NOSCRIPT_WITHOUT_BOX;
    if (element_has_presentational_hints_from_context(element, open_facts, state_questions))
        facts->answers |= ARRIVAL_ANSWERS_HINTS_FROM_CONTEXT;
    if (!element.part_names().is_empty() || element.has_inline_style_declarations())
        facts->answers |= ARRIVAL_ANSWERS_MAY_HAVE_PARTS_OR_INLINE_STYLE;
    if (has_flag(open_facts, ElementOpenFacts::Heading))
        facts->answers |= ARRIVAL_ANSWERS_HEADING;
    if (has_flag(open_facts, ElementOpenFacts::ReplacedContent))
        facts->answers |= ARRIVAL_ANSWERS_REPLACED_CONTENT;
    if (has_flag(open_facts, ElementOpenFacts::OwnDirectionality))
        facts->answers |= ARRIVAL_ANSWERS_OWN_DIRECTIONALITY;
}

void StyleEngineFFI::web_css_publish_element_beside_row(DOM::Node const* element_node, u8 publishes)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*element_node));
    if (publishes & BESIDE_ROW_PARTS_AND_INLINE_STYLE) {
        if (!element.part_names().is_empty())
            record_element_parts_changed(element);
        if (element.has_inline_style_declarations())
            record_element_inline_style_properties(element);
    }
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

void StyleEngineFFI::web_css_finish_subtree_arrivals(DOM::Node const* document_node, GC::Ref<DOM::Node> const* roots, size_t root_count, GC::Ref<DOM::Node> const* asked, size_t asked_count, bool publishes, bool took_in)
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
    if (publishes) {
        // NB: A tag read now may not be final, as an XML parser sets attributes after insertion, so none is left cached.
        for (size_t i = 0; i < asked_count; ++i)
            as<DOM::Element>(*asked[i]).invalidate_lang_value_of_inclusive_ancestors();
        DOM::Element::set_marks_on_focus_within_chain(document, false);
    }
    if (!took_in)
        return;
    // NB: An element shows a highlight only once it has an identity to be named by, which a hidden child can take
    //     without the tree changing.
    document.set_needs_highlight_style_update(PseudoElement::Selection);
    document.set_needs_highlight_style_update(PseudoElement::SearchText);
    document.set_needs_highlight_style_update(PseudoElement::SpellingError);
}

void record_node_moved_in_dom_order(DOM::Node& node, DOM::Node const& old_parent)
{
    auto* style_engine = style_engine_for(node);
    auto identity = node.style_node_id();
    if (!style_engine || identity == no_style_node)
        return;
    StyleEngineFFI::style_engine_unlink_style_node_from_dom_order(style_engine->host(), identity, old_parent.style_node_id());
    ensure_dom_order_parent_identity(node.parent(), *style_engine);
    GC::Ref<DOM::Node> nodes[] { node };
    StyleEngineFFI::style_engine_link_nodes_in_dom_order(style_engine->host(), nodes);
}

void record_element_moved(DOM::Element& element, DOM::Node* old_parent, DOM::Element* old_previous_sibling, DOM::Element* old_next_sibling, DOM::Element* old_assigned_slot)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;

    identify_style_tree_parent_of(element, *style_engine);
    StyleEngineFFI::FfiOldPlace old_place {
        .parent = old_parent,
        .previous_sibling = old_previous_sibling,
        .next_sibling = old_next_sibling,
        .assigned_slot = identity_of(old_assigned_slot).value(),
    };
    auto delta = StyleEngineFFI::style_engine_element_move(style_engine->host(), &element, assigned_slot_identity_of(element).value(), &old_place);
    auto const& previous = delta.old_relations;
    auto const& relations = delta.new_relations;
    if (previous.parent == relations.parent
        && previous.previous_element_sibling == relations.previous_element_sibling
        && previous.next_element_sibling == relations.next_element_sibling
        && previous.assigned_slot == relations.assigned_slot) {
        return;
    }

    // A heading's level counts the heading offset its ancestors declare, so moving under a
    // different ancestor can change it without the element itself changing at all.
    record_heading_levels_in_subtree(element);

    if (previous.parent != relations.parent) {
        // Language and directionality resolve through the parent chain, but are published facts
        // rather than computed values. Republish them for the moved subtree from its new place.
        Invalidation::invalidate_style_after_language_change(element);

        // Whether an SVG element's position must become static, and whether it gets a box at all, depends on the
        // elements above it. A preserved move changes that chain without giving the moved subtree another arrival
        // notification.
        element.for_each_shadow_including_inclusive_descendant([&](auto& node) {
            if (auto* descendant = as_if<DOM::Element>(node); descendant && descendant->namespace_uri() == Namespace::SVG && descendant->style_node_id() != no_style_node) {
                StyleEngineFFI::style_engine_set_element_adjustment_facts(style_engine->host(), descendant->style_node_id(), element_style_adjustment_facts(*descendant));
                StyleEngineFFI::style_engine_set_element_box_kind(style_engine->host(), descendant->style_node_id(), to_underlying(box_kind_for_layout(*descendant)));
                style_engine->record_derived_element_style_input_change(descendant->style_node_id(), StyleEngine::RecomputeStyle);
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
        style_engine->record_derived_element_style_input_change(element.style_node_id(), StyleEngine::RecomputeStyle);

        // The tree the element's light descendants stand in moved with it, which they answer for themselves. Their own
        // shadow trees are scopes of their own.
        if (previous.tree_scope != relations.tree_scope) {
            element.for_each_in_subtree_of_type<DOM::Element>([&](DOM::Element& descendant) {
                if (descendant.style_node_id() == no_style_node)
                    return TraversalDecision::Continue;
                auto assigned_slot = assigned_slot_identity_of(descendant);
                style_engine->record_element_relinked(descendant, assigned_slot, assigned_slot, TreeScopeID { previous.tree_scope });
                return TraversalDecision::Continue;
            });
            // The hosts it and those below it are exposed to as parts are those of the tree it stands in now.
            element.for_each_shadow_including_inclusive_descendant([](DOM::Node& node) {
                if (auto* moved = as_if<DOM::Element>(node))
                    record_element_parts_changed(*moved);
                return TraversalDecision::Continue;
            });
        }
    }

    // The relinking path rather than the neighbour one. A move rewrites the DOM's own links without
    // going through insertion or removal, so nothing has told the engine's relation columns that
    // anything happened: they are the engine's copy of the child sequence, and only a delta splices
    // them. Publishing this as a neighbour change leaves the columns holding the order the element
    // left, which is the order every positional question is then answered in.
    style_engine->record_tree_delta(delta);
}

void record_element_assigned_slot_changed(DOM::Element& element, DOM::Element* old_slot)
{
    StyleEngineFFI::style_engine_record_element_assigned_slot_changed(&element, old_slot);
}

void record_slot_assignment_changed(HTML::HTMLSlotElement& slot)
{
    // A slot is named for as long as it is in the engine's tree, and assignment runs inside the insertion that connects
    // it, before the connected flag is set. The identity is therefore the membership test here, rather than
    // style_engine_for().
    if (slot.style_node_id() == no_style_node || !slot.document().style_engine_tracks_tree())
        return;

    auto const& assigned = HTML::assigned_nodes_internal(slot);
    Vector<StyleNodeID, 8> identities;
    identities.ensure_capacity(assigned.size());
    for (auto const& slottable : assigned) {
        auto identity = slottable->style_node_id();
        if (identity != no_style_node)
            identities.unchecked_append(identity);
    }
    StyleEngineFFI::style_engine_set_slot_assigned_nodes(slot.document().style_computer().style_engine().host(), slot.style_node_id(), identities.span());
    Invalidation::invalidate_style_after_slot_assignment_changed(slot);
}

void StyleEngineFFI::web_css_record_slot_assignment_changed(DOM::Node const* slot)
{
    record_slot_assignment_changed(const_cast<HTML::HTMLSlotElement&>(as<HTML::HTMLSlotElement>(*slot)));
}

// `style_engine` is what style_engine_for() answers for the root of the subtree the element departs with, which it
// answers for every node of that subtree, as they are all connected or all not.
static void record_element_disconnecting(DOM::Element& element, StyleEngine* style_engine, StyleEngine::PreviousSiblings previous_siblings)
{
    if (!style_engine || element.style_node_id() == no_style_node)
        return;
    auto node = element.style_node_id();

    // Removing a slot can leave its slottables with no replacement. Publish their departure while
    // the slot still has an identity; assignment runs after the disconnect walk and cannot name the
    // old slot by then. If another slot takes over, the ordinary assignment path publishes the
    // subsequent arrival.
    if (auto* slot = as_if<HTML::HTMLSlotElement>(element)) {
        HTML::assign_slottables_if_needed(*slot);
        for (auto const& slottable : HTML::assigned_nodes_internal(*slot)) {
            auto* assigned_element = as_if<DOM::Element>(*slottable);
            if (!assigned_element || assigned_element->style_node_id() == no_style_node)
                continue;
            identify_style_tree_parent_of(*assigned_element, *style_engine);
            style_engine->record_element_relinked(*assigned_element, no_style_node, assigned_slot_identity_of(*assigned_element));
        }
    }

    style_engine->cancel_deferred_element_initial_features(element);

    identify_style_tree_parent_of(element, *style_engine);
    style_engine->record_element_departure(element, previous_siblings, assigned_slot_identity_of(element));

    // Dropping the identity is what makes a second removal a no-op rather than a double retirement.
    StyleEngineFFI::style_engine_unregister_style_node(element.document().style_computer().style_engine().host(), node.value());
    element.set_style_node_id(no_style_node);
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

// An element's heading level, which `:heading()` tests. It follows from what the element is plus
// the heading offset its ancestors declare, so it moves when the element does and when one of those
// attributes changes - not with anything the element itself publishes.
static void record_element_heading_level(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    auto const* heading = as_if<HTML::HTMLHeadingElement>(element);
    auto level = heading ? heading->computed_heading_level() : 0;
    StyleEngineFFI::style_engine_set_element_heading_level(style_engine->host(), element.style_node_id(), static_cast<u8>(min(level, 255u)));
}

// Republish the heading level of every element under one whose heading offset just moved.
static void record_heading_levels_in_subtree(DOM::Element& element)
{
    element.for_each_shadow_including_inclusive_descendant([](auto& node) {
        if (auto* descendant = as_if<DOM::Element>(node))
            record_element_heading_level(*descendant);
        return TraversalDecision::Continue;
    });
}

void record_element_language_and_directionality(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    auto const language = element.lang_view();
    // A language range is not a name, so `:lang()` compares against the tag itself rather than against the atom. The
    // engine is given the tag once per language, not once per element.
    StyleEngineFFI::style_engine_set_element_language(style_engine->host(), element.style_node_id().value(),
        language.has_value() ? style_engine->intern_text_atom(*language).value() : 0,
        StyleEngineFFI::ffi_utf16_view(language.value_or({})));

    record_element_directionality(element);

    // Reading the tag caches it, and this can run while the element is still being built - an XML
    // parser sets attributes after insertion, so the tag read here may not be the one it ends up
    // with. Drop the cache so the next read computes it from the finished element. The published
    // fact is not wrong for having been early: what a `:lang()` rule is routed by is that the tag
    // moved, and the move to its real value is published like any other.
    element.invalidate_lang_value();
}

void record_element_directionality(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    auto const directionality = element.directionality() == DOM::Element::Directionality::Rtl ? u"rtl"sv : u"ltr"sv;
    StyleEngineFFI::style_engine_set_element_directionality(style_engine->host(), element.style_node_id(), style_engine->intern_text_atom(directionality));
}

void record_element_custom_states_changed(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    Vector<StyleAtomID> atoms;
    if (auto states = element.custom_state_set()) {
        states->for_each_state([&](Utf16FlyString const& state) {
            atoms.append(style_engine->intern_atom(state));
        });
    }
    StyleEngineFFI::style_engine_set_element_custom_states(style_engine->host(), element.style_node_id(), atoms);
}

// Walk the chain of hosts outwards, carrying the names the element is addressable by at each level.
//
// A part name reaches the scope enclosing the element's own shadow root. Each host along the way
// forwards the names it chose to, under the names it chose, so the walk ends at the first host that
// forwards none of them. It reports both halves of what a `::part()` rule needs: every name the
// element answers to, and how far out the last of them reaches.
//
// The names and the hosts are also reported paired, one entry per name per level. A name reaches the
// tree the host forwarding it stands in and no other, so a rule writing one level's name while its
// outer compound describes another level's host names no element at all - which the union of the
// names and the outermost host on its own cannot express.
static StyleNodeID collect_part_exposure(DOM::Element const& element, Vector<Utf16FlyString>& pair_names, Vector<StyleNodeID>& pair_hosts)
{
    Vector<Utf16FlyString> names;
    for (auto const& part : element.part_names())
        names.append(part);

    StyleNodeID exposing_host;
    for (auto root = element.containing_shadow_root(); root && !names.is_empty();) {
        auto host = root->host();
        if (!host)
            break;
        exposing_host = host->style_node_id();

        for (auto const& name : names) {
            pair_names.append(name);
            pair_hosts.append(exposing_host);
        }

        Vector<Utf16FlyString> forwarded;
        host->for_each_exported_part([&](Utf16View inner, Utf16View outer) {
            auto inner_name = Utf16FlyString::from_utf16(inner);
            if (!names.contains_slow(inner_name))
                return;
            auto outer_name = Utf16FlyString::from_utf16(outer);
            if (!forwarded.contains_slow(outer_name))
                forwarded.append(outer_name);
        });
        names = move(forwarded);
        root = host->containing_shadow_root();
    }
    return exposing_host;
}

void record_element_parts_changed(DOM::Element& element)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    // A rule naming a forwarded part names the element under the forwarded name, so the names it
    // is exposed under are what it is published as - and the reach alongside them, because a host
    // usually forwards a name under the one it already had, which moves no name at all.
    Vector<Utf16FlyString> pair_names;
    Vector<StyleNodeID> pair_hosts;
    auto const exposing_host = collect_part_exposure(element, pair_names, pair_hosts);

    Vector<StyleAtomID> pair_atoms;
    pair_atoms.ensure_capacity(pair_names.size());
    for (auto const& name : pair_names)
        pair_atoms.unchecked_append(style_engine->intern_atom(name));
    style_engine->set_element_parts(element.style_node_id(), pair_atoms, pair_hosts);

    StyleEngineFFI::style_engine_set_element_part_exposure(style_engine->host(), element.style_node_id(), StyleAtomID { exposing_host.value() });
}

void record_element_emptiness_changed(DOM::Element& element, DOM::Node const& changing_child, bool counted_before, bool counts_after)
{
    auto* style_engine = style_engine_for_identified(element);
    if (!style_engine)
        return;

    // The engine reads an element's element children from its tree, so what it holds here is whether the element has
    // text: an element child that comes or goes beside the text leaves it as it is.
    auto has_other_text = false;
    for (GC::Ptr<DOM::Node const> child = element.first_child(); child; child = child->next_sibling()) {
        if (GC::Ptr<DOM::Text const> text = as_if<DOM::Text>(*child); text && child.ptr() != &changing_child && !text->data().is_empty()) {
            has_other_text = true;
            break;
        }
    }
    auto was_empty = !has_other_text && !counted_before;
    auto is_empty = !has_other_text && !counts_after;
    if (was_empty == is_empty)
        return;

    auto kind_of = [](bool empty) {
        return empty ? StyleEngineFFI::FfiFeatureValueKind::Present : StyleEngineFFI::FfiFeatureValueKind::Absent;
    };
    record_feature(element, StyleEngineFFI::FfiFeatureKind::Emptiness, 0, kind_of(is_empty), 0);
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

void record_shadow_root_disconnecting(DOM::ShadowRoot& shadow_root)
{
    auto node = shadow_root.style_node_id();
    if (node == no_style_node)
        return;
    if (auto* style_engine = style_engine_for(shadow_root))
        style_engine->record_shadow_root_departure(shadow_root);
    StyleEngineFFI::style_engine_unregister_style_node(shadow_root.document().style_computer().style_engine().host(), node.value());
    shadow_root.set_style_node_id(no_style_node);
}

// `walk` calls the function it is given with each shadow-including inclusive descendant of `root`, in shadow-including
// tree order, having numbered the scope of each shadow tree it enters, given the scope of `root`'s tree.
// `root_previous_siblings` tells whether the previous siblings of `root` still stand in the engine's tree.
template<typename Walk>
static void record_subtree_disconnecting_in_walk(DOM::Node& root, StyleEngine::PreviousSiblings root_previous_siblings, Walk const& walk)
{
    auto* style_engine = style_engine_for(root);
    // A hovered element that leaves the document takes the engine's hover off it, until it arrives again.
    if (auto const* hovered = style_engine ? hovered_element_of(root.document().hovered_node()) : nullptr; hovered && root.is_shadow_including_inclusive_ancestor_of(*hovered))
        style_engine->record_hover({});
    // Only the root leaves a child sequence that stays in the tree. Every node below it leaves with the sequence it
    // belongs to.
    // A shadow root holds no place in a child sequence.
    if (auto identity = root.style_node_id(); style_engine && identity != no_style_node && !root.is_shadow_root())
        StyleEngineFFI::style_engine_unlink_style_node_from_dom_order(style_engine->host(), identity, root.parent() ? root.parent()->style_node_id() : no_style_node);
    // NB: The walk numbers the scope of each shadow tree it enters, which the engine reads from the shadow root as an
    //     element in that tree departs.
    auto root_tree_scope = tree_scope_of(root.root());
    // OPTIMIZATION: Few subtrees hold a shadow root, so the vector that roots them is only made for one that does.
    Optional<GC::RootVector<GC::Ref<DOM::ShadowRoot>>> shadow_roots;
    Vector<StyleNodeID, 64> departing_texts;
    auto disconnect_element = [&](DOM::Node& node, TreeScopeID) {
        if (auto* element = as_if<DOM::Element>(node)) {
            // Children that waited leave with the element, which takes them in again as a whole wherever it arrives.
            element->set_child_style_arrivals_wait(false);
            record_element_disconnecting(*element, style_engine, &node == &root ? root_previous_siblings : StyleEngine::PreviousSiblings::Departed);
        } else if (auto* text = as_if<DOM::Text>(node)) {
            // OPTIMIZATION: Text nodes are far more common than shadow roots, so they are asked for first.
            if (style_engine && text->style_node_id() != no_style_node) {
                departing_texts.append(text->style_node_id());
                StyleEngineFFI::style_engine_unregister_style_node(text->document().style_computer().style_engine().host(), text->style_node_id().value());
                text->set_style_node_id(no_style_node);
            }
        } else if (auto* shadow_root = as_if<DOM::ShadowRoot>(node)) {
            if (!shadow_roots.has_value())
                shadow_roots.emplace();
            shadow_roots->append(*shadow_root);
        }
    };
    walk(root_tree_scope, disconnect_element);
    if (!departing_texts.is_empty())
        StyleEngineFFI::style_engine_retire_text_style_nodes(style_engine->host(), departing_texts.span());

    // Only once no element still names a shadow root as its parent can the root give up its own
    // identity.
    if (shadow_roots.has_value()) {
        for (auto const& shadow_root : *shadow_roots)
            record_shadow_root_disconnecting(shadow_root);
    }
}

void record_subtree_disconnecting(DOM::Node& root)
{
    record_subtree_disconnecting_in_walk(root, StyleEngine::PreviousSiblings::Arrived, [&](TreeScopeID root_tree_scope, auto& callback) {
        for_each_shadow_including_inclusive_descendant_with_scope(root, root_tree_scope, callback);
    });
}

// `shadow_including_inclusive_descendants` holds the shadow-including inclusive descendants of `root` in
// shadow-including tree order.
static void record_subtree_disconnecting_in_span(DOM::Node& root, StyleEngine::PreviousSiblings root_previous_siblings, ReadonlySpan<GC::Ref<DOM::Node>> shadow_including_inclusive_descendants)
{
    record_subtree_disconnecting_in_walk(root, root_previous_siblings, [&](TreeScopeID, auto& callback) {
        for (auto node : shadow_including_inclusive_descendants) {
            // NB: A shadow root comes right after its host, as the walk enters the shadow tree.
            if (auto* shadow_root = as_if<DOM::ShadowRoot>(*node))
                (void)tree_scope_of(*shadow_root);
            callback(*node, document_tree_scope);
        }
    });
}

void record_subtree_disconnecting(DOM::Node& root, ReadonlySpan<GC::Ref<DOM::Node>> shadow_including_inclusive_descendants)
{
    record_subtree_disconnecting_in_span(root, StyleEngine::PreviousSiblings::Arrived, shadow_including_inclusive_descendants);
}

void record_first_children_disconnecting(DOM::Node& parent, ReadonlySpan<GC::Ref<DOM::Node>> shadow_including_inclusive_descendants)
{
    // A text child leaving can leave its parent empty, and `:empty` is about the parent. Every text child with text that
    // leaves before the last one leaves that one behind, so only the departure of the last one of these children empties
    // the parent, and only where no child after them has text.
    // NB: The children after them are only looked at up to the first with text, so that removing many children in
    //     several runs does not look at the same children again for every run.
    auto* parent_element = as_if<DOM::Element>(parent);
    DOM::Node const* last_child_with_text = nullptr;
    DOM::Node const* last_child = nullptr;
    if (parent_element) {
        for (auto node : shadow_including_inclusive_descendants) {
            if (node->parent() != &parent)
                continue;
            last_child = node.ptr();
            if (auto const* text = as_if<DOM::Text>(*node); text && !text->data().is_empty())
                last_child_with_text = text;
        }
    }
    if (last_child_with_text) {
        for (auto const* child = last_child->next_sibling(); child; child = child->next_sibling()) {
            if (auto const* text = as_if<DOM::Text>(*child); text && !text->data().is_empty()) {
                last_child_with_text = nullptr;
                break;
            }
        }
    }

    // NB: Each child leaves as a subtree of its own, in tree order, as it does when the children are removed one at a
    //     time. The nodes of a child's subtree are the run from the child up to the next child.
    size_t start = 0;
    while (start < shadow_including_inclusive_descendants.size()) {
        auto& child = *shadow_including_inclusive_descendants[start];
        VERIFY(child.parent() == &parent);
        auto end = start + 1;
        while (end < shadow_including_inclusive_descendants.size() && shadow_including_inclusive_descendants[end]->parent() != &parent)
            ++end;

        if (&child == last_child_with_text && style_engine_for_identified(*parent_element))
            record_feature(*parent_element, StyleEngineFFI::FfiFeatureKind::Emptiness, 0, StyleEngineFFI::FfiFeatureValueKind::Present, 0);

        // NB: Every previous sibling of the child has departed before it, so none is left to name, and scanning past
        //     them would make removing many children quadratic.
        record_subtree_disconnecting_in_span(child, StyleEngine::PreviousSiblings::Departed, shadow_including_inclusive_descendants.slice(start, end - start));
        start = end;
    }
}

void record_shadow_root_connected(DOM::ShadowRoot& shadow_root)
{
    auto* style_engine = style_engine_for(shadow_root);
    if (!style_engine)
        return;
    // A host's shadow tree takes the place of its children in the flat tree, so children that waited below it arrive,
    // as do those a host waits with: a shadow host cannot wait to arrive.
    if (auto* host = shadow_root.host())
        StyleEngineFFI::style_engine_record_shadow_host_connected(host);
    // The root retakes its place here rather than when whatever next needs it happens to ask. A
    // scope's root is how a sheet attached to that scope is bounded, and an empty shadow tree has no
    // child whose relations would ask for it, so the scope would be left naming a node that has been
    // given up.
    (void)identity_of_shadow_root(shadow_root, *style_engine);
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors
// A handful of attribute names compare their values ASCII case-insensitively, but only on an HTML
// element in an HTML document. The element half is the namespace each element already publishes;
// this is the document half, and a selector is compiled against it, so it has to be said before any
// rule is.
static void publish_document_kind(DOM::Document& document)
{
    auto& style_engine = document.style_computer().style_engine();
    style_engine.publish_html_element_namespace(
        document.document_type() == DOM::Document::Type::HTML
            ? style_engine.intern_atom(Namespace::HTML)
            : 0);
}

// https://drafts.csswg.org/css-cascade-6/#scope-atrule
// An `@scope` with no `<scope-start>` roots at an element rather than at a selector, so nothing the
// compiler reads says where it is. Resolving it here is the same walk the matcher makes, and the
// engine names the answer by identity.
static constexpr StyleNodeID implicit_scope_root_of_the_containing_tree { 0xffffffff };

static StyleNodeID implicit_scope_root_of(StyleSheetState const* owner_style_sheet)
{
    if (!owner_style_sheet)
        return no_style_node;

    // If no <scope-start> is specified, the scoping root is the parent element of the owner node of
    // the stylesheet where the @scope rule is defined.
    if (auto* owner_node = const_cast<StyleSheetState&>(*owner_style_sheet).owner_node()) {
        if (auto parent = owner_node->parent_element())
            return parent->style_node_id();
    }

    // If no such element exists and the containing node tree is a shadow tree, then the scoping root
    // is the shadow host; otherwise it is the root of the containing node tree. Which of those holds
    // is a property of the scope a sheet is being asked in rather than of the sheet - one
    // constructed sheet can be adopted into several - so the engine resolves it while matching.
    return implicit_scope_root_of_the_containing_tree;
}

using CompilationVisitor = Function<bool(RustRule::Type, StyleSheetState const&, Parser::ValueParserFFI::NativeCompilationContext const&, Parser::ValueParserFFI::NativeCompilationResult const&)>;

static void visit_compilation(StyleSheetState const& sheet, u64 rule_identity, DOM::Document const& document, Parser::ValueParserFFI::NativeCompilationPurpose purpose, CompilationVisitor const& visit, Parser::ValueParserFFI::NativeStylePublication const& publication)
{
    // An implicit scope is named by its root's identity, which a root still waiting to arrive takes first.
    if (sheet.native_rules().has_implicit_scope())
        StyleEngineFFI::style_engine_take_in_pending_style_arrivals(document.style_computer().style_engine().host(), &document, Layout::ForcedReadScope { document });
    MediaEnvironmentSnapshot environment { document };
    Parser::ValueParserFFI::NativeCompilationCallbacks callbacks {
        .context = &visit,
        .import_source = [](void const* source, u64 identity, Parser::ValueParserFFI::NativeStyleSheet const* native_sheet) -> void const* {
            auto const& sheet = *static_cast<StyleSheetState const*>(source);
            auto* import = sheet.import_for_rule(identity);
            VERIFY(import);
            auto* imported = import->loaded_style_sheet();
            VERIFY(imported && imported->native_sheet().handle() == native_sheet);
            return imported;
        },
        .implicit_scope_root = [](void const* source) { return implicit_scope_root_of(static_cast<StyleSheetState const*>(source)).value(); },
        .visit_rule = [](void const* context, void const* source, u64, RustRule::Type rule_type, Parser::ValueParserFFI::NativeCompilationContext const* compilation, Parser::ValueParserFFI::NativeCompilationResult result) { return (*static_cast<CompilationVisitor const*>(context))(rule_type, *static_cast<StyleSheetState const*>(source), *compilation, result); },
    };
    if (purpose == Parser::ValueParserFFI::NativeCompilationPurpose::Rules)
        Parser::ValueParserFFI::rust_style_sheet_compile(sheet.native_sheet().handle(), rule_identity, &sheet, environment.ffi_environment(), &callbacks, &publication);
    else
        Parser::ValueParserFFI::rust_style_sheet_replace_selectors(sheet.native_sheet().handle(), rule_identity, &sheet, environment.ffi_environment(), &callbacks, &publication);
}

struct RuleCompilationContext {
    RuleCompilationContext(StyleEngine& style_engine, SheetID sheet_handle, u64 before_rule_identity, DOM::Document const& document, StyleComputer& style_computer)
        : style_engine(style_engine)
        , sheet_handle(sheet_handle)
        , before_rule_identity(before_rule_identity)
        , document(document)
        , style_computer(style_computer)
    {
    }

    StyleEngine& style_engine;
    SheetID sheet_handle;
    // The native identity of the compiled rule the rules go before, or 0 for the end of the sheet.
    u64 before_rule_identity;
    GC::Ref<DOM::Document const> document;
    GC::Ref<StyleComputer> style_computer;
};

static void publish_layer_order_for_sheet(StyleSheetState const& sheet, DOM::Document const& document)
{
    sheet.for_each_owning_style_scope([&](StyleScope& scope) {
        if (&scope.document() == &document)
            scope.publish_cascade_layer_order();
    });
}

enum class MayNameLayers : u8 {
    No,
    Yes,
};

static void compile_rules_into(RuleCompilationContext const& context, StyleSheetState const& sheet, u64 rule_identity = 0, Parser::ValueParserFFI::NativeCompilationPurpose purpose = Parser::ValueParserFFI::NativeCompilationPurpose::Rules, MayNameLayers may_name_layers = MayNameLayers::Yes)
{
    Parser::ValueParserFFI::NativeStylePublication publication {
        .host = context.style_engine.host(),
        .sheet = context.sheet_handle.value(),
        .before = context.before_rule_identity,
    };
    CompilationVisitor visit = [&](RustRule::Type rule_type, StyleSheetState const& source, auto const&, auto const& result) {
        if (purpose == Parser::ValueParserFFI::NativeCompilationPurpose::Selectors && result.published)
            context.style_computer->document().bump_style_environment_version();
        if (result.declares_transitions)
            context.style_engine.note_css_transitions_may_observe_style_changes();
        if (rule_type == RustRule::Type::CounterStyle) {
            source.for_each_owning_style_scope([](StyleScope& scope) {
                scope.invalidate_counter_style_cache();
            });
        }
        if (result.published)
            context.style_computer->register_style_engine_sheet_source(source);
        return true;
    };
    visit_compilation(sheet, rule_identity, *context.document, purpose, visit, publication);
    // OPTIMIZATION: The layer order is made from every rule of every sheet of the scope. Rules that name no layer
    //               leave it as it is.
    if (purpose == Parser::ValueParserFFI::NativeCompilationPurpose::Rules && may_name_layers == MayNameLayers::Yes)
        publish_layer_order_for_sheet(sheet, *context.document);
}

// Has the process keep the rules of `sheet`, a user agent sheet, where it does not yet. No document records them: a
// user agent sheet has no import, no scope and no owning style scope, and declares no transition.
void publish_user_agent_sheet(StyleSheetState const& sheet, DOM::Document const& document)
{
    MediaEnvironmentSnapshot environment { document };
    Parser::ValueParserFFI::NativeCompilationCallbacks callbacks {
        .context = nullptr,
        .import_source = [](void const*, u64, Parser::ValueParserFFI::NativeStyleSheet const*) -> void const* { VERIFY_NOT_REACHED(); },
        .implicit_scope_root = [](void const*) -> u32 { VERIFY_NOT_REACHED(); },
        .visit_rule = [](void const*, void const*, u64, RustRule::Type, Parser::ValueParserFFI::NativeCompilationContext const*, Parser::ValueParserFFI::NativeCompilationResult result) {
            VERIFY(!result.declares_transitions);
            return true; },
    };
    Parser::ValueParserFFI::rust_user_agent_style_sheet_publish(sheet.native_sheet().handle(), &sheet, environment.ffi_environment(), &callbacks);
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

// A constructed sheet compiles once per adopting document, so a mutation to it has to be replayed
// into every document engine holding a copy; every other sheet has exactly one owning document.
static void for_each_document_with_engine_copy(StyleSheetState& sheet, auto const& callback)
{
    if (sheet.constructed()) {
        GC::RootHashTable<DOM::Document*> documents;
        for (auto owner : sheet.owning_documents_or_shadow_roots())
            documents.set(&owner->document());
        for (auto* document : documents)
            callback(*document);
        // A constructed sheet remains bound to its constructor document while it is not adopted.
        // Keep that document's compiled copy synchronized so reattachment can reuse it.
        if (documents.is_empty()) {
            if (auto* document = const_cast<DOM::Document*>(sheet.constructor_document().ptr()))
                callback(*document);
        }
        return;
    }
    if (auto document = sheet.owning_document())
        callback(*document);
}

static void flush_deferred_style_change_events_for_sheet(StyleSheetState& sheet)
{
    for_each_document_with_engine_copy(sheet, [](DOM::Document& document) {
        document.flush_deferred_style_change_event();
    });
}

void flush_deferred_style_change_events_for_rule(CSSRule& rule)
{
    if (auto* sheet = owning_compiled_sheet(rule))
        flush_deferred_style_change_events_for_sheet(*sheet);
}

static bool rule_change_needs_style_environment_bump(RustRule const& rule)
{
    return Parser::ValueParserFFI::rust_rule_change_needs_style_environment_bump(rule.handle());
}

static bool sheet_can_share_compiled_style_sheet(StyleSheetState const& sheet)
{
    if (sheet.constructed() || sheet.compiled_style_sheet_is_unshareable())
        return false;
    if (sheet.owner_import() || sheet.parent_style_sheet() || !sheet.import_rules().is_empty())
        return false;
    if (!sheet.title().is_empty() || !sheet.native_rules().shared_contents_identity())
        return false;
    // NB: A link loads a sheet of its own, but the parse cache answers the same text with the same contents, as it
    //     does for style elements: components commonly link each shadow tree to one sheet.
    auto const* owner_node = sheet.owner_node();
    if (!owner_node || !(owner_node->is_html_style_element() || owner_node->is_svg_style_element() || owner_node->is_html_link_element()))
        return false;
    return !sheet.native_rules().has_implicit_scope();
}

static RefPtr<SharedCompiledStyleSheet> shared_compiled_style_sheet_for(StyleSheetState& sheet, TreeScopeID tree_scope, DOM::Document& document)
{
    if (!sheet_can_share_compiled_style_sheet(sheet))
        return nullptr;
    auto& style_computer = document.style_computer();
    auto& style_engine = style_computer.style_engine();
    SharedCompiledStyleSheetKey key { sheet.native_rules().shared_contents_identity(), sheet.style_resource_base_url().value_or(document.base_url()).serialize() };
    auto& shared_compiled_style_sheets = style_computer.shared_compiled_style_sheets();
    if (auto existing = shared_compiled_style_sheets.get(key); existing.has_value()) {
        // Each anonymous layer occurrence creates a distinct layer, even for identical contents.
        // Keep a separate program when another occurrence already occupies this scope.
        if ((*existing)->is_attached_to(tree_scope) && sheet.native_rules().has_anonymous_layer())
            return nullptr;
        if (!(*existing)->has_attachments())
            style_computer.detached_shared_compiled_style_sheets().remove_first_matching([&](auto const& detached) { return detached == key; });
        return *existing;
    }
    auto contents = StyleSheetState::create(sheet.native_rules().clone_shared_contents(), &document, RustMediaList {}, {});
    contents->set_base_url(sheet.style_resource_base_url().value_or(document.base_url()));
    auto sheet_id = style_engine.add_sheet(StyleEngineFFI::FfiCascadeOrigin::Author);
    contents->set_style_engine_sheet_id(sheet_id);
    RuleCompilationContext context { style_engine, sheet_id, 0, document, style_computer };
    compile_rules_into(context, *contents);
    contents->evaluate_media_queries(document);
    auto shared_compiled_style_sheet = make_ref_counted<SharedCompiledStyleSheet>(move(key), move(contents), sheet_id);
    shared_compiled_style_sheets.set(shared_compiled_style_sheet->key(), shared_compiled_style_sheet);
    return shared_compiled_style_sheet;
}

static void release_shared_compiled_style_sheet(SharedCompiledStyleSheetKey const& key, StyleComputer& style_computer)
{
    auto& shared_compiled_style_sheets = style_computer.shared_compiled_style_sheets();
    auto sheet_id = shared_compiled_style_sheets.get(key).value()->sheet_id();
    auto& style_engine = style_computer.style_engine();
    StyleEngineFFI::style_engine_begin_sheet_rules_replacement(style_engine.host(), sheet_id.value());
    style_engine.finish_sheet_rules_replacement(sheet_id);
    shared_compiled_style_sheets.remove(key);
    if (shared_compiled_style_sheets.is_empty())
        shared_compiled_style_sheets.clear();
}

static void detach_shared_compiled_style_sheet(SharedCompiledStyleSheet& sheet, u64 occurrence, TreeScopeID tree_scope, StyleComputer& style_computer)
{
    auto& style_engine = style_computer.style_engine();
    StyleEngineFFI::style_engine_detach_sheet_occurrence(style_engine.host(), tree_scope, occurrence);
    sheet.remove_attachment(tree_scope);
    if (sheet.has_attachments())
        return;

    // Pages commonly insert a sheet they removed a moment ago (or a framework re-creates one with the same text).
    // Keeping the compiled sheet for a while lets that arrival attach it again instead of compiling every rule anew,
    // and since it holds the parsed contents, the parse cache answers the arriving text without parsing it again.
    auto& detached = style_computer.detached_shared_compiled_style_sheets();
    detached.append(sheet.key());
    if (detached.size() > StyleComputer::max_detached_shared_compiled_style_sheets)
        release_shared_compiled_style_sheet(detached.take_first(), style_computer);
}

bool stop_sharing_compiled_style_sheet(StyleSheetState& sheet)
{
    if (!sheet.shared_compiled_style_sheet())
        return false;
    flush_deferred_style_change_events_for_sheet(sheet);
    RefPtr shared_compiled_style_sheet = sheet.shared_compiled_style_sheet();
    // The flush stopped sharing the sheet already.
    if (!shared_compiled_style_sheet)
        return true;
    sheet.mark_compiled_style_sheet_unshareable();
    GC::RootVector<GC::Ref<DOM::Node>> owners;
    for (auto const& owner : sheet.owning_documents_or_shadow_roots())
        owners.append(*owner);
    for (auto const& owner : owners) {
        auto tree_scope = tree_scope_of(owner);
        detach_shared_compiled_style_sheet(*shared_compiled_style_sheet, sheet.style_engine_occurrence_id(), tree_scope, owner->document().style_computer());
    }
    sheet.set_shared_compiled_style_sheet(nullptr);
    sheet.set_style_engine_sheet_id(0);
    for (auto const& owner : owners) {
        auto& style_scope = owner->is_shadow_root() ? as<DOM::ShadowRoot>(*owner).style_scope() : owner->document().style_scope();
        style_scope.attach_sheet_to_style_engine(sheet);
    }
    return true;
}

// A rule arrived in one document's engine. Compile it, and everything it brings with it, into the
// position it holds there.
static void record_style_rule_inserted_in(u64 identity, bool changes_environment, MayNameLayers may_name_layers, StyleSheetState& sheet, DOM::Document& document)
{
    document.flush_deferred_style_change_event();
    auto& style_computer = document.style_computer();
    auto sheet_id = style_computer.style_engine_sheet_id_for(sheet);
    if (sheet_id == 0)
        return;

    if (changes_environment)
        document.bump_style_environment_version();

    RuleCompilationContext context {
        style_computer.style_engine(),
        sheet_id,
        StyleEngineFFI::style_engine_native_rule_successor(style_computer.style_engine().host(), sheet_id.value(), sheet.native_sheet().handle(), identity),
        document,
        style_computer
    };
    compile_rules_into(context, sheet, identity, Parser::ValueParserFFI::NativeCompilationPurpose::Rules, may_name_layers);
}

// A rule arrived. Compile it, and everything it brings with it, into the position it holds.
void record_style_rule_inserted(CSSRule& rule)
{
    if (auto* source_sheet = rule.parent_style_sheet())
        record_style_rule_inserted(rule.native_rule(), *source_sheet);
}

static void record_style_rule_inserted(u64 identity, bool changes_environment, MayNameLayers may_name_layers, StyleSheetState& source_sheet)
{
    auto* sheet = owning_compiled_sheet(&source_sheet);
    if (!sheet || stop_sharing_compiled_style_sheet(*sheet))
        return;
    for_each_document_with_engine_copy(*sheet, [&](DOM::Document& document) {
        record_style_rule_inserted_in(identity, changes_environment, may_name_layers, *sheet, document);
    });
}

void record_style_rule_inserted(RustRule const& rule, StyleSheetState& source_sheet)
{
    auto may_name_layers = rule.is_style_rule_without_child_rules() ? MayNameLayers::No : MayNameLayers::Yes;
    record_style_rule_inserted(rule.identity(), rule_change_needs_style_environment_bump(rule), may_name_layers, source_sheet);
}

void record_imported_style_sheet_loaded(u64 import_rule_identity, StyleSheetState& source_sheet)
{
    record_style_rule_inserted(import_rule_identity, true, MayNameLayers::Yes, source_sheet);
}

// A rule left. Retire the identities it compiled into, so nothing it decided keeps deciding.
//
// The sheet is named rather than asked for, because removing a rule from its list detaches it: by
// the time this runs the rule no longer knows where it was.
void record_style_rule_removed(CSSRule& rule)
{
    auto* sheet = owning_compiled_sheet(rule);
    if (!sheet)
        return;
    record_style_rule_removed(*sheet, rule.native_rule());
}

void record_style_rule_removed(StyleSheetState& sheet_it_left, RustRule const& rule, StyleSheetState const* detached_import)
{
    if (stop_sharing_compiled_style_sheet(sheet_it_left))
        return;
    // An imported sheet's rules were compiled into the sheet that imports it.
    auto* compiled_sheet = owning_compiled_sheet(&sheet_it_left);
    for_each_document_with_engine_copy(sheet_it_left, [&](DOM::Document& document) {
        document.flush_deferred_style_change_event();
        auto& style_computer = document.style_computer();
        struct RemovalContext {
            GC::Ref<DOM::Document> document;
            StyleSheetState& sheet;
        } context { document, sheet_it_left };
        StyleEngineFFI::style_engine_remove_native_rule(
            style_computer.style_engine().host(),
            sheet_it_left.native_sheet().handle(),
            rule.handle(),
            detached_import ? detached_import->native_sheet().handle() : nullptr,
            compiled_sheet ? style_computer.style_engine_sheet_id_for(*compiled_sheet).value() : 0,
            &context,
            [](void* opaque, bool changes_environment, bool has_counter_style) {
                auto& context = *static_cast<RemovalContext*>(opaque);
                if (changes_environment)
                    context.document->bump_style_environment_version();
                if (has_counter_style) {
                    context.sheet.for_each_owning_style_scope([&](StyleScope& scope) {
                        if (&scope.node().document() != context.document.ptr())
                            return;
                        scope.invalidate_counter_style_cache();
                    });
                }
            },
            [](void* opaque, bool declares_layer) {
                auto& context = *static_cast<RemovalContext*>(opaque);
                if (declares_layer)
                    publish_layer_order_for_sheet(context.sheet, context.document);
            });
    });
}

// A rule kept its place and its declarations, and changed what it selects.
void record_style_rule_selector_changed(CSSStyleRule& rule)
{
    auto* sheet = owning_compiled_sheet(rule);
    if (!sheet || stop_sharing_compiled_style_sheet(*sheet))
        return;

    for_each_document_with_engine_copy(*sheet, [&](DOM::Document& document) {
        document.flush_deferred_style_change_event();
        auto& style_computer = document.style_computer();
        auto sheet_id = style_computer.style_engine_sheet_id_for(*sheet);
        if (sheet_id == 0)
            return;
        RuleCompilationContext context { style_computer.style_engine(), sheet_id, 0, document, style_computer };
        compile_rules_into(context, *sheet, rule.native_rule().identity(), Parser::ValueParserFFI::NativeCompilationPurpose::Selectors);
    });
}

// A rule kept its place and its selector, and changed what it declares.
void record_style_rule_declarations_changed(CSSRule& rule)
{
    if (auto* sheet = rule.parent_style_sheet())
        record_style_rule_declarations_changed(rule.native_rule(), *sheet);
}

void record_style_rule_declarations_changed(RustRule const& rule, StyleSheetState& source_sheet)
{
    auto* sheet = owning_compiled_sheet(&source_sheet);
    if (!sheet || stop_sharing_compiled_style_sheet(*sheet))
        return;

    for_each_document_with_engine_copy(*sheet, [&](DOM::Document& document) {
        document.flush_deferred_style_change_event();
        struct ChangeContext {
            GC::Ref<DOM::Document> document;
            bool changes_environment;
        } context { document, rule.type() != RustRule::Type::Keyframe && rule_change_needs_style_environment_bump(rule) };
        auto& style_computer = document.style_computer();
        auto& style_engine = style_computer.style_engine();
        if (StyleEngineFFI::style_engine_native_rule_declarations_changed(
                style_engine.host(), style_computer.style_engine_sheet_id_for(*sheet).value(), rule.handle(), &context,
                [](void* opaque) {
                    auto& context = *static_cast<ChangeContext*>(opaque);
                    if (context.changes_environment)
                        context.document->bump_style_environment_version();
                }))
            style_engine.note_css_transitions_may_observe_style_changes();
    });
}

// `replace()` swaps a sheet's whole rule list, so there is nothing of the old one to keep.
void record_stylesheet_rules_replaced(StyleSheetState& sheet)
{
    if (stop_sharing_compiled_style_sheet(sheet))
        return;
    for_each_document_with_engine_copy(sheet, [&](DOM::Document& document) {
        document.flush_deferred_style_change_event();
        auto& style_computer = document.style_computer();
        auto sheet_id = style_computer.style_engine_sheet_id_for(sheet);
        if (sheet_id == 0)
            return;
        auto& style_engine = style_computer.style_engine();
        StyleEngineFFI::style_engine_begin_sheet_rules_replacement(style_engine.host(), sheet_id.value());
        RuleCompilationContext context { style_engine, sheet_id, 0, document, style_computer };
        compile_rules_into(context, sheet);
        style_engine.finish_sheet_rules_replacement(sheet_id);
    });
}

void record_stylesheet_attached(StyleSheetState& sheet, DOM::Node& document_or_shadow_root, StyleSheetState* before)
{
    document_or_shadow_root.document().flush_deferred_style_change_event();
    // The attachment may compile the sheet's rules into a shared snapshot, whose native sheet they then name.
    document_or_shadow_root.document().note_style_sheet_set_change();
    publish_document_kind(document_or_shadow_root.document());
    auto& style_computer = document_or_shadow_root.document().style_computer();
    auto& style_engine = style_computer.style_engine();
    auto sheet_id = style_computer.style_engine_sheet_id_for(sheet);
    auto first_attachment = sheet_id == 0;
    auto tree_scope = tree_scope_of(document_or_shadow_root);
    if (first_attachment) {
        if (auto shared_compiled_style_sheet = shared_compiled_style_sheet_for(sheet, tree_scope, document_or_shadow_root.document())) {
            sheet_id = shared_compiled_style_sheet->sheet_id();
            sheet.set_shared_compiled_style_sheet(move(shared_compiled_style_sheet));
        } else {
            sheet_id = style_engine.add_sheet(StyleEngineFFI::FfiCascadeOrigin::Author);
        }
        style_computer.set_style_engine_sheet_id_for(sheet, sheet_id);
    }
    // A sheet attached to a shadow root is bounded by the tree it decides in, and what bounds it is
    // that tree's root. Attaching the root to its host numbers the scope but puts nothing in it, so
    // a component that attaches and then adopts - which is the ordinary order - would name a scope
    // the engine cannot place and be answered for with the whole document.
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(document_or_shadow_root))
        (void)identity_of_shadow_root(*shadow_root, style_engine);

    // Naming the successor rather than a position is what lets the engine keep order as tokens: an
    // insertion writes one label and renumbers nothing.
    StyleEngineFFI::style_engine_attach_sheet_occurrence(style_engine.host(),
        sheet_id, tree_scope, sheet.style_engine_occurrence_id(), before ? before->style_engine_occurrence_id() : 0,
        !sheet.disabled() && sheet.native_media_list().matches());
    if (first_attachment) {
        if (auto* shared_compiled_style_sheet = sheet.shared_compiled_style_sheet())
            shared_compiled_style_sheet->add_attachment(tree_scope);
    }

    // A constructed sheet can be configured before anything adopts it, so attachment is its first
    // opportunity to publish the condition state.
    if (sheet.constructed()) {
        sheet.evaluate_media_queries(document_or_shadow_root.document());
        StyleEngineFFI::style_engine_set_sheet_occurrence_conditions(style_engine.host(), tree_scope, sheet.style_engine_occurrence_id(), !sheet.disabled() && sheet.native_media_list().matches());
    }

    // Layer ranks belong to the attachment's tree scope. Publishing them while attaching keeps the
    // first transaction for a new shadow tree from matching with the document scope's order. The
    // rule-cache build is too late: it can happen while consuming that transaction's answers.
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(document_or_shadow_root))
        shadow_root->style_scope().publish_cascade_layer_order(&sheet);
    else
        document_or_shadow_root.document().style_scope().publish_cascade_layer_order(&sheet);

    // A sheet arrives with a condition state, and that state is otherwise only published when it
    // moves. A constructed sheet is built disabled or given media before anything adopts it, with no
    // scope to publish either to, so an attachment is where the engine hears them - and its media
    // has never been evaluated against a document before this either. A sheet in a style sheet list
    // is announced by the list, which does this for itself.
    // A sheet's rules belong to the sheet, not to an attachment. Compiling them again when the same
    // sheet is adopted into a second scope, or moved from one to another, would give it two copies
    // of every rule.
    if (!first_attachment || sheet.shared_compiled_style_sheet())
        return;
    RuleCompilationContext context { style_engine, sheet_id, 0, document_or_shadow_root.document(), style_computer };
    compile_rules_into(context, sheet);

    // OPTIMIZATION: Until a document's first style update, the render owner has nothing else to do for it, so it takes
    //               each sheet's rules in as the sheet arrives, beside the parser, rather than the first style update
    //               waiting while it takes in every sheet the document parsed.
    if (auto& document = document_or_shadow_root.document(); document.navigable() && !document.has_completed_style_update())
        StyleEngineFFI::style_engine_stream_rule_writes(style_engine.host());
}

// The user-agent and user origins have no style sheet list to attach from, so nothing announces
// them the way an author sheet announces itself. They still carry the rules a great deal of state
// invalidation depends on: `:focus-visible` outlines come from the user-agent sheet, and a content
// blocker's `span:hover` comes from the user one. An engine that owns state invalidation without
// knowing those rules silently stops invalidating for them.
//
// The user-agent sheets are shared between documents, so their StyleEngine identities cannot live on
// the sheet object the way an author sheet's does; they are held here, per document, alongside the
// sheets they name. The user sheet is rebuilt rather than edited when content blockers change, so
// the set is compared by identity. A set that keeps the order of the sheets it had attaches only the
// sheets new to it; any other difference re-attaches the set whole.
// The key the document's user-agent and user sheets are collected under: its mode, whether it holds MathML or SVG, its
// kind, and its user sheet, which is rebuilt rather than edited. The sheets the key names are shared, or held by the
// recorded set, so an equal key names the sheets that were recorded.
static StyleComputer::NonAuthorStyleSheetsKey non_author_style_sheets_key(DOM::Document& document)
{
    auto& style_scope = document.style_scope();
    style_scope.build_user_style_sheet_if_needed();
    return {
        .in_quirks_mode = document.in_quirks_mode(),
        .needs_mathml_and_svg_user_agent_style_sheets = document.needs_mathml_and_svg_user_agent_style_sheets(),
        .is_html_document = document.document_type() == DOM::Document::Type::HTML,
        .user_style_sheet = style_scope.m_user_style_sheet.ptr(),
        .injected_user_style_sheets_version = style_scope.injected_user_style_sheets_version(),
    };
}

// Whether the user-agent and user sheets the document's scope holds are the ones recorded with the style engine, in
// order.
bool non_author_stylesheets_are_recorded(DOM::Document const& document)
{
    auto& mutable_document = const_cast<DOM::Document&>(document);
    return mutable_document.style_computer().non_author_style_sheets_key() == non_author_style_sheets_key(mutable_document);
}

void record_non_author_stylesheets(DOM::Document& document)
{
    auto& style_computer = document.style_computer();
    auto& style_scope = document.style_scope();

    // OPTIMIZATION: The sheets follow from the key, so an unchanged key leaves nothing to collect or compare.
    auto key = non_author_style_sheets_key(document);
    if (style_computer.non_author_style_sheets_key() == key)
        return;
    ScopeGuard record_key = [&] {
        style_computer.non_author_style_sheets_key() = key;
    };

    publish_document_kind(document);

    Vector<NonnullRefPtr<StyleSheetState>> sheets;
    Vector<StyleEngineFFI::FfiCascadeOrigin> origins;
    for (auto origin : { CascadeOrigin::UserAgent, CascadeOrigin::User }) {
        style_scope.for_each_stylesheet(origin, [&](StyleSheetState& sheet) {
            sheets.append(sheet);
            origins.append(origin == CascadeOrigin::UserAgent ? StyleEngineFFI::FfiCascadeOrigin::UserAgent : StyleEngineFFI::FfiCascadeOrigin::User);
        });
    }

    auto& recorded = style_computer.non_author_style_sheets();
    auto recorded_sheets_match = [&] {
        if (recorded.size() != sheets.size())
            return false;
        for (size_t index = 0; index < sheets.size(); ++index) {
            if (recorded[index].sheet != sheets[index])
                return false;
        }
        return true;
    };
    if (recorded_sheets_match())
        return;

    document.flush_deferred_style_change_event();
    if (recorded_sheets_match())
        return;

    auto& style_engine = style_computer.style_engine();

    // These origins cascade before every author sheet, so each is inserted ahead of the first one
    // rather than appended. Inserting each new sheet before that same successor keeps them in the
    // order they were collected.
    SheetID first_author_sheet;
    for (auto const& sheet : document.style_scope().style_sheets()) {
        if (sheet->style_engine_sheet_id() != 0) {
            first_author_sheet = sheet->style_engine_sheet_id();
            break;
        }
    }

    auto attach_sheet = [&](size_t index, SheetID successor) {
        // A user agent sheet's rules are the process's: the first document needing the sheet has them compiled, and
        // each document only notes what its media leave out of them.
        if (origins[index] == StyleEngineFFI::FfiCascadeOrigin::UserAgent) {
            publish_user_agent_sheet(*sheets[index], document);
            SheetID sheet_id { StyleEngineFFI::style_engine_add_user_agent_sheet(style_engine.host(), sheets[index]->native_sheet().identity()) };
            StyleEngineFFI::style_engine_attach_sheet(style_engine.host(), sheet_id, document_tree_scope, successor);
            style_computer.register_style_engine_sheet_source(*sheets[index]);
            MediaEnvironmentSnapshot environment { document };
            Parser::ValueParserFFI::rust_style_sheet_publish_failing_conditions(sheets[index]->native_sheet().handle(), style_engine.host(), environment.ffi_environment());
            return StyleComputer::NonAuthorStyleSheet { sheets[index], sheet_id };
        }
        auto sheet_id = style_engine.add_sheet(origins[index]);
        StyleEngineFFI::style_engine_attach_sheet(style_engine.host(), sheet_id, document_tree_scope, successor);
        RuleCompilationContext context { style_engine, sheet_id, 0, document, style_computer };
        compile_rules_into(context, *sheets[index]);
        return StyleComputer::NonAuthorStyleSheet { sheets[index], sheet_id };
    };

    // OPTIMIZATION: A document takes in the MathML and SVG user-agent sheets once it first holds such an element, and
    //               a new user sheet replaces the old one. The sheets recorded before that stay keep their places
    //               among them, so only the sheets that left are detached and the new ones attached, each before the
    //               sheet that follows it, rather than detaching every sheet and routing all of their rules again.
    auto recorded_index_of = [&](StyleSheetState const& sheet) -> Optional<size_t> {
        for (size_t index = 0; index < recorded.size(); ++index) {
            if (recorded[index].sheet.ptr() == &sheet)
                return index;
        }
        return {};
    };
    auto recorded_sheets_keep_their_order = [&] {
        Optional<size_t> previous;
        for (auto const& sheet : sheets) {
            auto index = recorded_index_of(*sheet);
            if (!index.has_value())
                continue;
            if (previous.has_value() && *index < *previous)
                return false;
            previous = index;
        }
        return true;
    };
    if (recorded_sheets_keep_their_order()) {
        for (auto const& entry : recorded) {
            auto stays = false;
            for (auto const& sheet : sheets)
                stays |= sheet.ptr() == entry.sheet.ptr();
            if (!stays)
                StyleEngineFFI::style_engine_detach_sheet(style_engine.host(), entry.sheet_id, document_tree_scope);
        }
        Vector<StyleComputer::NonAuthorStyleSheet> updated;
        for (size_t index = 0; index < sheets.size(); ++index) {
            if (auto recorded_index = recorded_index_of(*sheets[index]); recorded_index.has_value()) {
                updated.append(recorded[*recorded_index]);
                continue;
            }
            auto successor = first_author_sheet;
            for (size_t next = index + 1; next < sheets.size(); ++next) {
                if (auto recorded_index = recorded_index_of(*sheets[next]); recorded_index.has_value()) {
                    successor = recorded[*recorded_index].sheet_id;
                    break;
                }
            }
            updated.append(attach_sheet(index, successor));
        }
        recorded = move(updated);
        return;
    }

    for (auto const& entry : recorded)
        StyleEngineFFI::style_engine_detach_sheet(style_engine.host(), entry.sheet_id, document_tree_scope);
    recorded.clear();
    for (size_t index = 0; index < sheets.size(); ++index)
        recorded.append(attach_sheet(index, first_author_sheet));
}

void record_stylesheet_rule_conditions(StyleSheetState& sheet)
{
    auto* engine_sheet = owning_compiled_sheet(&sheet);
    if (!engine_sheet)
        return;
    for_each_document_with_engine_copy(*engine_sheet, [&](DOM::Document& document) {
        record_stylesheet_rule_conditions(sheet, document);
    });
}

void record_stylesheet_rule_conditions(StyleSheetState& sheet, DOM::Document& document)
{
    auto* engine_sheet = sheet.owner_import() ? owning_compiled_sheet(&sheet) : &sheet;
    if (!engine_sheet)
        return;
    document.flush_deferred_style_change_event();
    auto& style_computer = document.style_computer();
    // Imported rules inherit the conditions of every enclosing import. Starting at an imported
    // sheet would lose those gates and could re-enable rules beneath a non-matching import.
    MediaEnvironmentSnapshot environment { document };
    Parser::ValueParserFFI::rust_style_sheet_publish_conditions(
        engine_sheet->native_sheet().handle(), style_computer.style_engine().host(), environment.ffi_environment());
}

void record_stylesheet_conditions(StyleSheetState& sheet, DOM::Node& document_or_shadow_root, bool conditions_hold)
{
    document_or_shadow_root.document().flush_deferred_style_change_event();
    auto* engine_sheet = owning_compiled_sheet(&sheet);
    if (!engine_sheet)
        return;
    // An imported sheet gates only its own rules, not the entire enclosing engine sheet.
    if (engine_sheet != &sheet) {
        record_stylesheet_rule_conditions(*engine_sheet, document_or_shadow_root.document());
        return;
    }
    auto& style_computer = document_or_shadow_root.document().style_computer();
    auto sheet_id = style_computer.style_engine_sheet_id_for(*engine_sheet);
    if (sheet_id == 0)
        return;
    StyleEngineFFI::style_engine_set_sheet_occurrence_conditions(style_computer.style_engine().host(), tree_scope_of(document_or_shadow_root), sheet.style_engine_occurrence_id(), conditions_hold);
}

void record_stylesheet_detached(StyleSheetState& sheet, DOM::Node& document_or_shadow_root)
{
    document_or_shadow_root.document().flush_deferred_style_change_event();
    document_or_shadow_root.document().note_style_sheet_set_change();
    auto& style_computer = document_or_shadow_root.document().style_computer();
    auto sheet_id = style_computer.style_engine_sheet_id_for(sheet);
    if (sheet_id == 0)
        return;
    auto tree_scope = tree_scope_of(document_or_shadow_root);
    auto* shared_compiled_style_sheet = sheet.shared_compiled_style_sheet();
    if (!shared_compiled_style_sheet) {
        StyleEngineFFI::style_engine_detach_sheet_occurrence(style_computer.style_engine().host(), tree_scope, sheet.style_engine_occurrence_id());
        return;
    }
    detach_shared_compiled_style_sheet(*shared_compiled_style_sheet, sheet.style_engine_occurrence_id(), tree_scope, style_computer);
    if (sheet.owning_documents_or_shadow_roots().is_empty()) {
        sheet.set_shared_compiled_style_sheet(nullptr);
        sheet.set_style_engine_sheet_id(0);
    }
}

// Every boolean pseudo-class the parser can produce has a fact, so the switch is exhaustive over
// them. The pseudo-classes with no entry are the ones StyleEngine models as operators rather than
// facts -- positional, logical, structural, and the parameterized ones -- and those change with
// inputs the engine already routes, not with a state transition published here.
#include <LibWeb/StyleEngineStateFactsGenerated.inc>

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
    // element by a state, for record_element_state_changed() to release the children waiting with it.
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

void record_element_state_changed(DOM::Element& element, PseudoClass pseudo_class, bool new_value)
{
    auto fact = state_fact_for(pseudo_class);
    if (!fact.has_value())
        return;
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine) {
        StyleEngineFFI::style_engine_record_waiting_element_state_changed(&element, to_underlying(*fact));
        return;
    }

    style_engine->record_state_delta({
        .node = element.style_node_id().value(),
        .fact = *fact,
        .new_value = new_value,
    });
}

static void record_feature(
    DOM::Element& element,
    StyleEngineFFI::FfiFeatureKind kind,
    StyleAtomID name_atom,
    StyleEngineFFI::FfiFeatureValueKind new_kind,
    StyleAtomID new_atom)
{
    auto* style_engine = style_engine_for_published(element);
    if (!style_engine)
        return;

    style_engine->record_local_feature_delta(
        {
            .node = element.style_node_id().value(),
            .feature_kind = kind,
            .name_atom = name_atom.value(),
            .new_kind = new_kind,
            .new_atom = new_atom.value(),
        });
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
        record_heading_levels_in_subtree(element);

    // Attribute presence decides whether the element cascades presentational hints. Changing
    // only a value cannot move that fact, except for an input's type, which also decides its
    // box adjustments and whether it supports dimension attributes.
    if (old_value.has_value() != new_value.has_value() || name == HTML::AttributeNames::type)
        record_element_adjustment_facts(element);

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
