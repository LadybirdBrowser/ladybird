/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16StringBuilder.h>
#include <LibGC/RootHashTable.h>
#include <LibGC/RootVector.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EditingHostManager.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/LiveNodeList.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/ElementInternals.h>
#include <LibWeb/HTML/EventHandler.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBaseElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLDetailsElement.h>
#include <LibWeb/HTML/HTMLDialogElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFrameSetElement.h>
#include <LibWeb/HTML/HTMLHeadingElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLabelElement.h>
#include <LibWeb/HTML/HTMLMeterElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLParagraphElement.h>
#include <LibWeb/HTML/HTMLProgressElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

struct HTMLElement::RareData final
    : DOM::Element::RareData
    , FormAssociatedElement::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<DOM::NodeList> labels;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#attached-internals
    GC::Ptr<ElementInternals> attached_internals;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    OrderedHashMap<Utf16FlyString, Utf16String> internal_content_attribute_map;
};

void HTMLElement::RareData::visit_edges(Cell::Visitor& visitor)
{
    DOM::Element::RareData::visit_edges(visitor);
    FormAssociatedElement::RareData::visit_edges(visitor);
    visitor.visit(labels);
    visitor.visit(attached_internals);
}

OwnPtr<DOM::Node::RareData> HTMLElement::create_rare_data() const
{
    return make<RareData>();
}

HTMLElement::RareData& HTMLElement::ensure_html_element_rare_data() const
{
    return static_cast<RareData&>(ensure_rare_data());
}

HTMLElement::RareData* HTMLElement::html_element_rare_data()
{
    return static_cast<RareData*>(rare_data());
}

HTMLElement::RareData const* HTMLElement::html_element_rare_data() const
{
    return static_cast<RareData const*>(rare_data());
}

FormAssociatedElement::RareData* HTMLElement::form_associated_rare_data()
{
    return html_element_rare_data();
}

FormAssociatedElement::RareData const* HTMLElement::form_associated_rare_data() const
{
    return html_element_rare_data();
}

FormAssociatedElement::RareData& HTMLElement::ensure_form_associated_rare_data()
{
    return ensure_html_element_rare_data();
}

// https://w3c.github.io/webdriver/#dfn-clear-algorithm
// NB: libweb_rust runs the clear algorithm of a class that has one in Rust, or else the reset algorithm, which the
//     class defines in either language, see Rust/src/html/form_controls.rs.
void HTMLElement::clear_algorithm()
{
    DOM::RustFFI::rust_html_run_clear_algorithm(this);
}

HTMLElement::HTMLElement(DOM::VtableProbe probe)
    : Element(probe)
{
}

HTMLElement::HTMLElement(DOM::RustMadePrefix prefix)
    : Element(prefix)
{
    // NB: libweb_rust reads an HTML element as the HTMLElementPrefix it starts with.
    static_assert(sizeof(HTMLElement) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    // NB: An HTML element keeps its state in DOM::Element::m_html_element_state, and has no fields of its own.
    static_assert(sizeof(HTMLElement) == sizeof(DOM::Element));
}

HTMLElement::~HTMLElement() = default;

// `:popover-open` is a fact about the element, and the style engine is told what an element now
// holds rather than asking. The top layer marks the element for its own reasons; that says nothing
// about which selectors reach it.
bool HTMLElement::is_focusable() const
{
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-button-element
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    if (is_html_button_element()) {
        // NB: The buttons an input's own shadow tree holds, such as its spin buttons and its search clear button,
        //     work the input from the pointer alone, and focus stays with the input.
        if (auto shadow_root = containing_shadow_root(); shadow_root && shadow_root->is_user_agent_internal() && is<HTMLInputElement>(shadow_root->host()))
            return false;
        return !DOM::RustFFI::rust_html_is_disabled_form_control(this)
            && meets_focusable_area_rendering_requirements();
    }

    // NB: Whether dialog elements are generally focusable is up to the user agent, see the dialog focusing steps. They
    //     are focusable areas wherever they meet the rendering requirements.
    if (is<HTMLDialogElement>(*this))
        return meets_focusable_area_rendering_requirements();

    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    if (is_html_area_element()) {
        // NB: Platform conventions decide whether an area element without a tabindex attribute is a focusable area.
        //     Like other engines, only area elements that create a hyperlink are considered focusable areas.
        if (!creates_a_hyperlink() && !HTML::parse_integer(attribute(HTML::AttributeNames::tabindex).value_or({})).has_value())
            return false;

        // The shapes of area elements in an image map associated with an img element that is being rendered and is
        // not inert.
        // NB: Area elements are never rendered themselves, so the rendering and inertness requirements apply to an
        //     associated image element instead.
        return HTMLImageElement::first_associated_with_area(*this, [](HTMLImageElement& image_element) {
            return image_element.meets_focusable_area_rendering_requirements() && !image_element.is_inert();
        }) != nullptr;
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-a-element
    // a elements that have an href attribute
    auto is_anchor_with_href = [this] {
        return is_html_anchor_element() && has_attribute(HTML::AttributeNames::href);
    };
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-summary-element
    // summary elements that are the first summary element child of a details element
    auto is_summary_for_its_parent_details = [this] {
        return is<HTMLSummaryElement>(*this) && DOM::RustFFI::rust_html_summary_is_summary_for_its_parent_details(this);
    };
    return (Base::is_focusable() || is_editing_host() || is_anchor_with_href() || is_summary_for_its_parent_details())
        && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/dom.html#set-the-inner-text-steps
// NB: libweb_rust runs the steps, see Rust/src/html/inner_text.rs.
void HTMLElement::set_inner_text(Utf16View const& text)
{
    if (text.has_latin1_storage())
        DOM::RustFFI::rust_html_set_the_inner_text_steps(this, text.latin1_span().data(), nullptr, text.length_in_code_units());
    else
        DOM::RustFFI::rust_html_set_the_inner_text_steps(this, nullptr, reinterpret_cast<u16 const*>(text.utf16_span().data()), text.length_in_code_units());
}

static bool is_table_row_box(Layout::Node const& node)
{
    auto const* box = as_if<Layout::NodeWithStyle>(node);
    return box && box->display().is_table_row();
}

static bool is_table_row_group_box(Layout::Node const& node)
{
    auto const* box = as_if<Layout::NodeWithStyle>(node);
    if (!box || !box->display().is_internal())
        return false;
    return first_is_one_of(box->display().internal(), CSS::DisplayInternal::TableRowGroup, CSS::DisplayInternal::TableHeaderGroup, CSS::DisplayInternal::TableFooterGroup);
}

static bool is_followed_by_table_cell_box(Layout::Node const& cell)
{
    for (auto const* sibling = cell.next_sibling(); sibling; sibling = sibling->next_sibling()) {
        auto const* box = as_if<Layout::NodeWithStyle>(*sibling);
        // AD-HOC: The cells that complete a row shorter than its table hold no content, so they do not count, matching
        //         other engines.
        if (box && box->display().is_table_cell() && !box->is_missing_table_cell())
            return true;
    }
    return false;
}

static bool is_followed_by_table_row_box(Layout::Node const& row)
{
    auto has_later_row = [](Layout::Node const& node) {
        for (auto const* sibling = node.next_sibling(); sibling; sibling = sibling->next_sibling()) {
            if (is_table_row_box(*sibling))
                return true;
            if (is_table_row_group_box(*sibling)) {
                for (auto const* child = sibling->first_child(); child; child = child->next_sibling()) {
                    if (is_table_row_box(*child))
                        return true;
                }
            }
        }
        return false;
    };
    if (has_later_row(row))
        return true;
    auto const* parent = row.parent();
    return parent && is_table_row_group_box(*parent) && has_later_row(*parent);
}

// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
// NB: libweb_rust runs the steps, and reads what they need from the layout node of each node here.
void HTMLElement::rust_rendered_text_box(void const* read, DOM::Node* node, DOM::RustFFI::RenderedTextBox* rendered_box)
{
    auto const* layout_node = node->layout_node(*static_cast<Layout::BegunRead const*>(read));
    if (!layout_node)
        return;
    rendered_box->flags = DOM::RustFFI::RENDERED_TEXT_BOX_HAS_LAYOUT_NODE;
    if (!layout_node->has_style_or_parent_with_style())
        return;
    rendered_box->flags |= DOM::RustFFI::RENDERED_TEXT_BOX_HAS_STYLE;

    auto const* layout_node_with_style = as_if<Layout::NodeWithStyle>(*layout_node);
    auto const& style_node = layout_node_with_style ? *layout_node_with_style : *layout_node->parent();
    auto set_flag = [&](u16 flag, bool value) {
        if (value)
            rendered_box->flags |= flag;
    };
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_VISIBLE, style_node.visibility() == CSS::Visibility::Visible);
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_CONTENT_VISIBILITY_HIDDEN, style_node.content_visibility() == CSS::ContentVisibility::Hidden);
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_ATOMIC_INLINE, layout_node->is_atomic_inline());
    if (auto const* layout_text_node = as_if<Layout::TextNode>(layout_node)) {
        rendered_box->flags |= DOM::RustFFI::RENDERED_TEXT_BOX_TEXT;
        if (style_node.visibility() == CSS::Visibility::Visible && style_node.content_visibility() != CSS::ContentVisibility::Hidden) {
            rendered_box->text = layout_text_node->rendered_text_for_dom().into_raw();
            rendered_box->white_space_collapse = to_underlying(CSS::white_space_collapse_from_inherited_bits(style_node.inherited_set_values().bits));
        }
        return;
    }
    auto display = style_node.display();
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_TABLE_CELL, display.is_table_cell());
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_TABLE_ROW, display.is_table_row());
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_NOT_LAST_TABLE_CELL, display.is_table_cell() && is_followed_by_table_cell_box(*layout_node));
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_NOT_LAST_TABLE_ROW, display.is_table_row() && is_followed_by_table_row_box(*layout_node));
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_BLOCK_LEVEL_OR_TABLE_CAPTION, display.is_block_outside() || display.is_table_caption());
}

// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
Utf16String HTMLElement::get_the_text_steps()
{
    // 1. If element is not being rendered or if the user agent is a non-CSS user agent, then return element's descendant text content.
    Layout::ForcedReadScope read { document() };
    document().update_layout(DOM::UpdateLayoutReason::HTMLElementGetTheTextSteps);
    if (!has_layout_box())
        return descendant_text_content();

    auto const* layout_node = this->layout_node(read);
    if (layout_node->content_visibility() == CSS::ContentVisibility::Hidden)
        return {};

    // NB: libweb_rust runs the remaining steps, see Rust/src/html/inner_text.rs.
    Layout::BegunRead const* begun_read = read;
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_get_the_text_steps(this, begun_read, layout_node->is_inline_node()));
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-innertext
Utf16String HTMLElement::inner_text()
{
    // The innerText and outerText getter steps are to return the result of running get the text steps with this.
    return get_the_text_steps();
}

static bool any_ancestor_establishes_a_fixed_position_containing_block(Layout::NodeWithStyle const& node)
{
    return Layout::RustFFI::layout_row_any_ancestor_establishes_a_fixed_position_containing_block(node.document_host(), Layout::Node::slot_id(&node));
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-scrollparent
GC::Ptr<DOM::Element> HTMLElement::scroll_parent() const
{
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementScrollParent);

    // 1. If any of the following holds true, return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position containing block.
    if (!layout_node(read))
        return nullptr;
    if (is_document_element())
        return nullptr;
    if (is_html_body_element())
        return nullptr;
    bool const no_ancestor_establishes_a_fixed_position_containing_block = !any_ancestor_establishes_a_fixed_position_containing_block(*layout_node(read));
    if (layout_node(read)->is_fixed_position() && no_ancestor_establishes_a_fixed_position_containing_block)
        return nullptr;

    // 2. Let ancestor be the containing block of the element in the flat tree and repeat these substeps:
    auto ancestor = layout_node(read)->containing_block();
    while (ancestor) {
        // 1. If ancestor is the initial containing block, return the scrollingElement for the element’s document if it
        //    is not closed-shadow-hidden from the element, otherwise return null.
        if (ancestor->is_viewport()) {
            auto const scrolling_element = document().scrolling_element();
            if (scrolling_element && !scrolling_element->is_closed_shadow_hidden_from(*this))
                return const_cast<Element*>(scrolling_element.ptr());
            return nullptr;
        }

        // 2. If ancestor is not closed-shadow-hidden from the element, and is a scroll container, terminate this
        //    algorithm and return ancestor.
        if ((ancestor->dom_node() && !ancestor->dom_node()->is_closed_shadow_hidden_from(*this))
            && ancestor->is_scroll_container()) {
            return const_cast<Element*>(static_cast<DOM::Element const*>(ancestor->dom_node()));
        }

        // 3. If the computed value of the position property of ancestor is fixed, and no ancestor establishes a fixed
        //    position containing block, terminate this algorithm and return null.
        if (ancestor->position() == CSS::Positioning::Fixed && no_ancestor_establishes_a_fixed_position_containing_block)
            return nullptr;

        // 4. Let ancestor be the containing block of ancestor in the flat tree.
        ancestor = ancestor->containing_block();
    }

    return nullptr;
}

// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
// NB: libweb_rust runs the steps, see Rust/src/html/offset_parent.rs.
GC::Ptr<DOM::Element> HTMLElement::offset_parent() const
{
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetParent);
    Layout::BegunRead const* begun_read = read;
    return static_cast<DOM::Element*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_offset_parent(this, begun_read)));
}

bool HTMLElement::rust_offset_parent_step(void const* read, DOM::Node* node, DOM::RustFFI::OffsetParentStep step)
{
    auto const& element = as<DOM::Element>(*node);
    auto const* layout_node = element.layout_node(*static_cast<Layout::BegunRead const*>(read));
    switch (step) {
    case DOM::RustFFI::OffsetParentStep::HasLayoutNode:
        return layout_node;
    case DOM::RustFFI::OffsetParentStep::LayoutNodeIsFixedPosition:
        return layout_node && layout_node->is_fixed_position();
    case DOM::RustFFI::OffsetParentStep::NoAncestorEstablishesAFixedPositionContainingBlock:
        return !any_ancestor_establishes_a_fixed_position_containing_block(*layout_node);
    case DOM::RustFFI::OffsetParentStep::StylePositionIsFixed: {
        auto reset_bits = element.style_reset_bits();
        VERIFY(reset_bits.has_value());
        return CSS::position_from_reset_bits(*reset_bits) == CSS::Positioning::Fixed;
    }
    case DOM::RustFFI::OffsetParentStep::StylePositionIsStatic: {
        auto style = element.computed_style();
        VERIFY(style);
        return style->position() == CSS::Positioning::Static;
    }
    case DOM::RustFFI::OffsetParentStep::EstablishesAFixedPositioningContainingBlock:
        return layout_node && layout_node->establishes_a_fixed_positioning_containing_block();
    case DOM::RustFFI::OffsetParentStep::IsPositionedOrEstablishesAnAbsolutePositioningContainingBlock:
        return layout_node && (layout_node->is_positioned() || layout_node->establishes_an_absolute_positioning_containing_block());
    }
    VERIFY_NOT_REACHED();
}

// NB: Sticky positioning moves a box by an offset that depends on the scroll position and is resolved after layout, so
//     it is added to the box's position separately.
static CSSPixelPoint sticky_offset_of(Layout::Node const& layout_node)
{
    if (!Painting::has_sticky_positioned_inclusive_ancestor(layout_node))
        return {};
    return Painting::accumulated_sticky_offset(layout_node);
}

// https://www.w3.org/TR/cssom-view-1/#dom-htmlelement-offsettop
int HTMLElement::offset_top() const
{
    // 1. If the element is the HTML body element or does not have any associated CSS layout box
    //    return zero and terminate this algorithm.
    if (is<HTML::HTMLBodyElement>(*this))
        return 0;

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetTop);

    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
    CSSPixels top_border_edge_of_element = Painting::absolute_border_box_rect(*layout_node).y() + sticky_offset_of(*layout_node).y();

    // 2. If the offsetParent of the element is null
    //    return the y-coordinate of the top border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors, and terminate this algorithm.
    auto offset_parent = this->offset_parent();
    auto const* offset_parent_layout_node = offset_parent ? offset_parent->layout_node(read) : nullptr;
    if (!offset_parent_layout_node || !Painting::has_committed_box(*offset_parent_layout_node)) {
        return round(CSS::unscaled(top_border_edge_of_element, CSS::effective_zoom(*layout_node))).to_int();
    }

    // 3. Return the result of subtracting the y-coordinate of the top padding edge
    //    of the first box associated with the offsetParent of the element
    //    from the y-coordinate of the top border edge of the first box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors.

    // NOTE: We give special treatment to the body element to match other browsers.
    //       Spec bug: https://github.com/w3c/csswg-drafts/issues/10549

    CSSPixels top_padding_edge_of_offset_parent;
    if (offset_parent->is_html_body_element() && !Painting::is_positioned(*offset_parent_layout_node)) {
        top_padding_edge_of_offset_parent = 0;
    } else {
        top_padding_edge_of_offset_parent = Painting::absolute_padding_box_rect(*offset_parent_layout_node).y() + sticky_offset_of(*offset_parent_layout_node).y();
    }
    return round(CSS::unscaled(top_border_edge_of_element - top_padding_edge_of_offset_parent, CSS::effective_zoom(*layout_node))).to_int();
}

// https://www.w3.org/TR/cssom-view-1/#dom-htmlelement-offsetleft
int HTMLElement::offset_left() const
{
    // 1. If the element is the HTML body element or does not have any associated CSS layout box return zero and terminate this algorithm.
    if (is<HTML::HTMLBodyElement>(*this))
        return 0;

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLElementOffsetLeft);

    auto const* layout_node = principal_layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
    CSSPixels left_border_edge_of_element = Painting::absolute_border_box_rect(*layout_node).x() + sticky_offset_of(*layout_node).x();

    // 2. If the offsetParent of the element is null
    //    return the x-coordinate of the left border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors, and terminate this algorithm.
    auto offset_parent = this->offset_parent();
    auto const* offset_parent_layout_node = offset_parent ? offset_parent->layout_node(read) : nullptr;
    if (!offset_parent_layout_node || !Painting::has_committed_box(*offset_parent_layout_node)) {
        return round(CSS::unscaled(left_border_edge_of_element, CSS::effective_zoom(*layout_node))).to_int();
    }

    // 3. Return the result of subtracting the x-coordinate of the left padding edge
    //    of the first CSS layout box associated with the offsetParent of the element
    //    from the x-coordinate of the left border edge of the first CSS layout box associated with the element,
    //    relative to the initial containing block origin,
    //    ignoring any transforms that apply to the element and its ancestors.

    // NOTE: We give special treatment to the body element to match other browsers.
    //       Spec bug: https://github.com/w3c/csswg-drafts/issues/10549

    CSSPixels left_padding_edge_of_offset_parent;
    if (offset_parent->is_html_body_element() && !Painting::is_positioned(*offset_parent_layout_node)) {
        left_padding_edge_of_offset_parent = 0;
    } else {
        left_padding_edge_of_offset_parent = Painting::absolute_padding_box_rect(*offset_parent_layout_node).x() + sticky_offset_of(*offset_parent_layout_node).x();
    }
    return round(CSS::unscaled(left_border_edge_of_element - left_padding_edge_of_offset_parent, CSS::effective_zoom(*layout_node))).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetwidth
int HTMLElement::offset_width() const
{
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    auto const* layout_node = const_cast<DOM::Document&>(document()).box_whose_committed_size_answers_read(*this, DOM::UpdateLayoutReason::HTMLElementOffsetWidth, read);
    if (!layout_node)
        layout_node = principal_layout_node(read);

    // 1. If the element does not have any associated box return zero and terminate this algorithm.
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // 2. Return the unscaled width of the axis-aligned bounding box of the border boxes of all fragments generated by
    //    the element’s principal box, ignoring any transforms that apply to the element and its ancestors.
    //
    //    If the element’s principal box is an inline-level box which was "split" by a block-level descendant, also
    //    include fragments generated by the block-level descendants, unless they are zero width or height.
    return round(CSS::unscaled(Painting::border_box_rect_of_fragments(*layout_node).width(), CSS::effective_zoom(*layout_node))).to_int();
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetheight
int HTMLElement::offset_height() const
{
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    Layout::ForcedReadScope read { document() };
    auto const* layout_node = const_cast<DOM::Document&>(document()).box_whose_committed_size_answers_read(*this, DOM::UpdateLayoutReason::HTMLElementOffsetHeight, read);
    if (!layout_node)
        layout_node = principal_layout_node(read);

    // 1. If the element does not have any associated box return zero and terminate this algorithm.
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return 0;

    // 2. Return the unscaled height of the axis-aligned bounding box of the border boxes of all fragments generated by
    //    the element’s principal box, ignoring any transforms that apply to the element and its ancestors.
    //
    //    If the element’s principal box is an inline-level box which was "split" by a block-level descendant, also
    //    include fragments generated by the block-level descendants, unless they are zero width or height.
    return round(CSS::unscaled(Painting::border_box_rect_of_fragments(*layout_node).height(), CSS::effective_zoom(*layout_node))).to_int();
}

void HTMLElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    struct PreviousReadWriteState {
        GC::Ptr<DOM::Element> element;
        bool value;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(element); }
    };
    // OPTIMIZATION: Only a change of contenteditable needs the states, so no other change pays for the rooted vector.
    Optional<GC::RootVector<PreviousReadWriteState>> previous_read_write_states;
    if (name == HTML::AttributeNames::contenteditable && old_value != value) {
        previous_read_write_states.emplace();
        for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
            previous_read_write_states->append({ element, SelectorMatching::element_matches_state(element, CSS::PseudoClass::ReadWrite) });
            return TraversalDecision::Continue;
        });
    }

    Base::attribute_changed(name, old_value, value, namespace_);
    HTMLOrSVGOrMathMLElement::attribute_changed(name, old_value, value, namespace_);

    if (name == HTML::AttributeNames::contenteditable) {
        auto state = DOM::RustFFI::rust_html_content_editable_state(value.has_value() ? value->raw_identity() : 0);
        m_html_element_state = (m_html_element_state & ~DOM::RustFFI::HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK) | state;
        set_element_core_flag(DOM::RustFFI::ELEMENT_HAS_CONTENT_EDITABLE_STATE, content_editable_state() != ContentEditableState::Inherit);
        recompute_editable_subtree_flags_and_repaint();
        if (previous_read_write_states.has_value()) {
            for (auto const& state : *previous_read_write_states)
                CSS::Invalidation::invalidate_style_after_read_write_state_change(*state.element, state.value);
        }
    } else if (name == HTML::AttributeNames::inert) {
        // https://html.spec.whatwg.org/multipage/interaction.html#the-inert-attribute
        // The inert attribute is a boolean attribute that indicates, by its presence, that the element and all its flat tree descendants which don't otherwise escape inertness
        // (such as modal dialogs) are to be made inert by the user agent.
        update_inertness(*this, blocking_modal_dialog(document()));
    }

    // 1. If namespace is not null, or localName is not the name of an event handler content attribute on element, then return.
    if (!namespace_.has_value() && name.view().starts_with(u"on"sv)) {
#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)               \
    if (name == HTML::AttributeNames::attribute_name) {       \
        element_event_handler_attribute_changed(name, value); \
    }
        ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
    }

    [&]() {
        // https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:concept-element-attributes-change-ext
        // https://whatpr.org/html/9457/popover.html#the-popover-attribute:concept-element-attributes-change-ext
        // The following attribute change steps, given element, localName, oldValue, value, and namespace, are used for all HTML elements:

        // 1. If namespace is not null, then return.
        if (namespace_.has_value())
            return;

        // 2. If localName is not popover, then return.
        if (name != HTML::AttributeNames::popover)
            return;

        // 3. If element's popover visibility state is in the showing state
        //    and oldValue and value are in different states,
        //    then run the hide popover algorithm given element, true, true, false, true, and null.
        // NB: libweb_rust compares the states and hides the popover, see Rust/src/html/popover.rs.
        if (popover_visibility_state() == PopoverVisibilityState::Showing)
            DOM::RustFFI::rust_html_popover_attribute_changed(this, old_value.has_value() ? old_value->raw_identity() : 0, value.has_value() ? value->raw_identity() : 0);
    }();

    // NB: libweb_rust runs the attribute change steps of form-associated elements, see Rust/src/html/form_controls.rs.
}

void HTMLElement::disabled_state_may_have_changed()
{
    if (auto* input = as_if<HTMLInputElement>(*this))
        Painting::push_form_control_paint_facts(*input);
    set_needs_repaint();
    // NB: A disabled control is barred from constraint validation.
    if (is_form_associated_element())
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

// https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
// NB: Inertness reaches into shadow trees, so this looks past a shadow root to its host.
static bool nearest_html_element_is_inert(DOM::Node const* node)
{
    for (; node; node = node->parent_or_shadow_host_node()) {
        if (auto const* html_element = as_if<HTMLElement>(*node))
            return html_element->is_inert();
        // NB: A node connected to a document blocked by a modal dialog is inert, whether or not an HTML element is above
        //     it, as in a document whose document element is an svg element.
        if (auto const* document = as_if<DOM::Document>(*node))
            return HTMLElement::blocking_modal_dialog(*document);
    }
    return false;
}

// https://html.spec.whatwg.org/multipage/interactive-elements.html#blocked-by-a-modal-dialog
// NB: A document is blocked by the topmost modal dialog in its top layer.
HTMLElement const* HTMLElement::blocking_modal_dialog(DOM::Document const& document)
{
    auto elements = document.top_layer_elements();
    for (size_t i = elements.size(); i > 0; --i) {
        if (auto const* dialog = as_if<HTMLDialogElement>(elements[i - 1].ptr()); dialog && dialog_is_modal(*dialog))
            return dialog;
    }
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
static bool should_be_inert(HTMLElement const& element, HTMLElement const* blocking_modal_dialog)
{
    // The inert attribute makes its element and the element's flat tree descendants that don't otherwise escape
    // inertness inert. While a document is blocked by a modal dialog, every node connected to it is inert, except the
    // dialog and its flat tree descendants, which escape inertness.
    if (element.has_attribute(HTML::AttributeNames::inert))
        return true;
    if (&element == blocking_modal_dialog)
        return false;
    // NB: Inertness passes down the flat tree, so an element a slot in the dialog shows escapes inertness with it.
    // OPTIMIZATION: The nearest HTML element above has its inertness worked out already, as update_inertness() visits
    //               shadow trees, and so slots, before the children of their hosts, and ancestors first.
    for (auto const* node = element.flat_tree_parent(); node; node = node->flat_tree_parent()) {
        if (auto const* html_element = as_if<HTMLElement>(*node))
            return html_element->is_inert();
    }
    return blocking_modal_dialog && element.is_connected();
}

void HTMLElement::update_inertness_after_modal_blocking_change(HTMLElement& dialog)
{
    // NB: The top layer is up to date with the dialog's is modal flag, so the non-HTML nodes whose inertness the walk
    //     publishes read the same blocking dialog from it. The document element may be no HTML element, as in an SVG
    //     document, so the walk starts at the document.
    auto& document = dialog.document();
    update_inertness(document, blocking_modal_dialog(document));
}

void HTMLElement::update_inertness_after_assigned_slot_change(DOM::Node& slottable, DOM::Node* old_slot, DOM::Node* new_slot)
{
    // NB: Inertness passes down the flat tree, so a slottable takes the inertness of the slot it is assigned to, or of
    //     its host where it has none. The children of a slot are its fallback content, which is in the flat tree below
    //     the slot only while no slottable is assigned to it, so their inertness follows its assignment too.
    auto const* blocking_dialog = blocking_modal_dialog(slottable.document());
    update_inertness_where_stale(slottable, blocking_dialog);
    for (auto* slot : { old_slot, new_slot }) {
        if (!slot)
            continue;
        for (auto* child = slot->first_child(); child; child = child->next_sibling())
            update_inertness_where_stale(*child, blocking_dialog);
    }
}

// Updates the inertness of node, a node whose flat tree parent may have changed or changed its inertness, and of its
// flat tree descendants.
void HTMLElement::update_inertness_where_stale(DOM::Node& node, HTMLElement const* blocking_modal_dialog)
{
    // NB: Text takes the inertness of its flat tree parent when asked, but the paint facts it published keep it.
    if (is<DOM::Text>(node)) {
        node.publish_dom_paint_facts();
        return;
    }
    if (!is<DOM::Element>(node))
        return;
    // OPTIMIZATION: An HTML element whose inertness stays as it is keeps that of its flat tree descendants as it is too.
    if (auto* html_element = as_if<HTMLElement>(node); html_element && html_element->is_inert() == should_be_inert(*html_element, blocking_modal_dialog))
        return;
    update_inertness(node, blocking_modal_dialog);
}

// Updates the inertness of the HTML elements among the shadow-including inclusive descendants of root.
void HTMLElement::update_inertness(DOM::Node& root, HTMLElement const* blocking_modal_dialog)
{
    // NB: An inert element behaves as if it were not editable, which :read-write and :read-only tell.
    struct PreviousReadWriteState {
        GC::Ptr<DOM::Element> element;
        bool value;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(element); }
    };
    GC::RootVector<PreviousReadWriteState> previous_read_write_states;
    root.for_each_shadow_including_inclusive_descendant([&](DOM::Node& node) {
        if (auto* element = as_if<DOM::Element>(node))
            previous_read_write_states.append({ *element, SelectorMatching::element_matches_state(*element, CSS::PseudoClass::ReadWrite) });
        return TraversalDecision::Continue;
    });

    // NB: The nodes assigned to a slot in the walk are in the flat tree below it, but outside the walk where the walk
    //     starts in the shadow tree, so they are updated once the slot is. The walk visits them itself where it visits
    //     the slot's host.
    GC::RootHashTable<HTMLSlotElement const*> walked_slots;
    GC::RootHashTable<DOM::ShadowRoot const*> seen_shadow_roots;
    GC::RootVector<GC::Ref<DOM::Element>> hosts_outside_walk;
    root.for_each_shadow_including_inclusive_descendant([&](DOM::Node& node) {
        auto* element = as_if<HTMLElement>(node);
        if (!element) {
            node.publish_dom_paint_facts();
            return TraversalDecision::Continue;
        }
        if (auto* slot = as_if<HTMLSlotElement>(*element)) {
            walked_slots.set(slot);
            if (auto* shadow_root = as_if<DOM::ShadowRoot>(slot->root()); shadow_root && shadow_root->host()
                && seen_shadow_roots.set(shadow_root) == HashSetResult::InsertedNewEntry
                && !root.is_shadow_including_inclusive_ancestor_of(*shadow_root->host())) {
                hosts_outside_walk.append(*shadow_root->host());
            }
        }
        auto is_inert = should_be_inert(*element, blocking_modal_dialog);
        if (element->is_inert() != is_inert) {
            element->set_inert(is_inert);
            element->publish_dom_paint_facts();
        }
        return TraversalDecision::Continue;
    });
    for (auto const& host : hosts_outside_walk) {
        for (auto* child = host->first_child(); child; child = child->next_sibling()) {
            if (auto slot = DOM::assigned_slot_for_node(*child); slot && walked_slots.contains(slot.ptr()))
                update_inertness_where_stale(*child, blocking_modal_dialog);
        }
    }
    for (auto const& state : previous_read_write_states)
        CSS::Invalidation::invalidate_style_after_read_write_state_change(*state.element, state.value);
    root.document().page().keyboard_scroll_editability_changed(root.document());
}

WebIDL::ExceptionOr<void> HTMLElement::cloned(Web::DOM::Node& copy, bool clone_children) const
{
    TRY(Base::cloned(copy, clone_children));
    TRY(HTMLOrSVGOrMathMLElement::cloned(copy, clone_children));
    return {};
}

void HTMLElement::inserted()
{
    // NB: libweb_rust leaves out the call for some elements where these steps have nothing to do for them, as
    //     connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs works out, which a change to these
    //     steps must keep in step.
    Base::inserted();
    HTMLOrSVGOrMathMLElement::inserted();

    // OPTIMIZATION: The inserted descendants of an element that this update reached already have the inertness they
    //               should, so they skip the walk over their own subtrees.
    if (!has_attribute(HTML::AttributeNames::inert)) {
        auto const* blocking_modal_dialog = HTMLElement::blocking_modal_dialog(document());
        if (is_inert() != should_be_inert(*this, blocking_modal_dialog))
            update_inertness(*this, blocking_modal_dialog);
    }

    if (is_form_associated_element()) {
        // NB: libweb_rust runs the insertion steps of a form-associated element, see Rust/src/html/form_owner.rs.
        //     While the insertion steps of a subtree run, the nearest form element at or above its parent is worked
        //     out once, for every control in the subtree.
        DOM::Node* subtree_insertion_parent = nullptr;
        DOM::Element* nearest_inclusive_form_ancestor_of_parent = nullptr;
        if (auto* subtree_insertion_scope = document().subtree_insertion_scope()) {
            subtree_insertion_parent = &subtree_insertion_scope->parent();
            nearest_inclusive_form_ancestor_of_parent = subtree_insertion_scope->nearest_inclusive_form_ancestor_of_parent();
        }
        DOM::RustFFI::rust_html_form_associated_element_was_inserted(this, subtree_insertion_parent, nearest_inclusive_form_ancestor_of_parent);

        // The control brought its constraints into a form and whatever fieldsets are above it, and
        // `:invalid` on either of those is a statement about the controls under it.
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-synthetic-pointer-event
bool HTMLElement::fire_a_synthetic_pointer_event(Utf16FlyString const& type, DOM::Element& target, NotTrusted not_trusted, u32 modifiers)
{
    // 1. Let event be the result of creating an event using PointerEvent.
    // 2. Initialize event's type attribute to e.
    // NB: Synthetic pointer events are not generated by a pointing device. Pointer Events requires their pointerId to
    //     be -1 and their pointerType to be the empty string.
    //     https://w3c.github.io/pointerevents/#click-auxclick-and-contextmenu
    UIEvents::PointerEventOptions options;
    options.pointer_id = -1;
    options.ctrl_key = modifiers & UIEvents::Mod_Ctrl;
    options.shift_key = modifiers & UIEvents::Mod_Shift;
    options.alt_key = modifiers & UIEvents::Mod_Alt;
    options.meta_key = modifiers & UIEvents::Mod_Super;
    if (auto browsing_context = target.document().browsing_context())
        options.view = browsing_context->window_proxy();
    auto event = UIEvents::create_pointer_event(type, options, 0, 0, 0, 0, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(target)));

    // 3. Initialize event's bubbles and cancelable attributes to true.
    event->set_bubbles(true);
    event->set_cancelable(true);

    // 4. Set event's composed flag.
    event->set_composed(true);

    // 5. If the not trusted flag is set, initialize event's isTrusted attribute to false.
    if (not_trusted == NotTrusted::Yes) {
        event->set_is_trusted(false);
    }

    // 6. Initialize event's ctrlKey, shiftKey, altKey, and metaKey attributes according to the current state
    //    of the key input device, if any (false for any keys that are not available).

    // 7. Initialize event's view attribute to target's node document's Window object, if any, and null otherwise.
    // NB: These attributes are initialized through options when creating the event above.

    // FIXME: 8. event's getModifierState() method is to return values appropriately describing the current state of the key input device.

    // 9. Return the result of dispatching event at target.
    return target.dispatch_event(event);
}

// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels-dev
GC::Ptr<DOM::NodeList> HTMLElement::labels()
{
    // Labelable elements and all input elements have a live NodeList object associated with them that represents the list of label elements, in tree order,
    // whose labeled control is the element in question. The labels IDL attribute of labelable elements that are not form-associated custom elements,
    // and the labels IDL attribute of input elements, on getting, must return that NodeList object, and that same value must always be returned,
    // unless this element is an input element whose type attribute is in the Hidden state, in which case it must instead return null.
    if (!is_labelable())
        return {};

    auto& labels = ensure_html_element_rare_data().labels;
    if (!labels) {
        auto filter = GC::create_function(heap(), GC::captures(*this), [](HTMLElement const& element, DOM::Node const& node) {
            return is<HTMLLabelElement>(node) && DOM::RustFFI::rust_html_label_control(&node) == &element;
        });
        labels = DOM::LiveNodeList::create(root(), DOM::LiveNodeList::Scope::Descendants, filter, DOM::LiveNodeList::Kind::Labels);
    }

    return labels;
}

void HTMLElement::click()
{
    DOM::RustFFI::rust_html_element_click(this);
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
// https://html.spec.whatwg.org/multipage/forms.html#category-label
bool HTMLElement::input_element_is_labelable() const
{
    return static_cast<HTMLInputElement const&>(*this).type_state() != HTMLInputElement::TypeAttributeState::Hidden;
}

// https://drafts.csswg.org/css-ui/#devolvable
bool HTMLElement::input_element_is_devolvable_widget() const
{
    auto const& input = static_cast<HTMLInputElement const&>(*this);
    using TypeAttributeState = HTMLInputElement::TypeAttributeState;
    switch (input.type_state()) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-text-entry-widget
    // An input element whose type attribute is in the Text, Telephone, URL, or Email state, is a devolvable widget.
    case TypeAttributeState::Text:
    case TypeAttributeState::Telephone:
    case TypeAttributeState::URL:
    case TypeAttributeState::Email:
    // An input element whose type attribute is in the Search state is a devolvable widget.
    case TypeAttributeState::Search:
    // An input element whose type attribute is in the Password state is a devolvable widget.
    case TypeAttributeState::Password:
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-domain-specific-widgets
    // An input element whose type attribute is in the Date state is a devolvable widget [...]
    // An input element whose type attribute is in the Month state is a devolvable widget [...]
    // An input element whose type attribute is in the Week state is a devolvable widget [...]
    // An input element whose type attribute is in the Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Local Date and Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Number state is a devolvable widget [...]
    case TypeAttributeState::Date:
    case TypeAttributeState::Month:
    case TypeAttributeState::Week:
    case TypeAttributeState::Time:
    case TypeAttributeState::LocalDateAndTime:
    case TypeAttributeState::Number:
        return true;
    default:
        // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
        // When an element uses button layout, it is a devolvable widget [...]
        return input.uses_button_layout();
    }
}

OrderedHashMap<Utf16FlyString, Utf16String>& HTMLElement::internal_content_attribute_map()
{
    return ensure_html_element_rare_data().internal_content_attribute_map;
}

Optional<Utf16String> HTMLElement::internal_content_attribute(Utf16FlyString const& name) const
{
    auto const* rare_data = html_element_rare_data();
    if (!rare_data)
        return {};
    return rare_data->internal_content_attribute_map.get(name).copy();
}

// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
Optional<Utf16String> HTMLElement::default_aria_state_or_property_value(Utf16FlyString const& state_or_property) const
{
    // https://w3c.github.io/html-aam/#el-h1-h6
    // NB: The default aria-level of a heading element is the number in its tag name.
    if (state_or_property == ARIA::AttributeNames::aria_level && is<HTMLHeadingElement>(*this))
        return Utf16String::formatted("{}", local_name().code_unit_at(1) - '0');

    // Similarly, for a custom element element, the default ARIA state and property semantics, for a state or property
    // named stateOrProperty, are determined as follows:
    if (!is_custom())
        return {};

    // 1. If element's attached internals is non-null:
    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
    // NB: The associated elements are given by default_aria_state_or_property_elements(). They are also stored with an
    //     empty string value in the internal content attribute map, so we return no value for them here.
    if (auto const* rare_data = html_element_rare_data(); rare_data && rare_data->attached_internals) {
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)      \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) \
        return {};
        ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
        ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    }

    // 2. If element's internal content attribute map[stateOrProperty] exists, then return it.
    // 3. Return the default value for stateOrProperty.
    // NB: The caller falls back to the default value when we return no value.
    return internal_content_attribute(state_or_property);
}

// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
Optional<GC::RootVector<GC::Ref<DOM::Element>>> HTMLElement::default_aria_state_or_property_elements(Utf16FlyString const& state_or_property) const
{
    // NB: This is step 1 of the default ARIA state and property semantics of a custom element, for the states and
    //     properties that refer to elements.
    if (!is_custom())
        return {};

    // 1. If element's attached internals is non-null:
    auto const* rare_data = html_element_rare_data();
    if (!rare_data || !rare_data->attached_internals)
        return {};
    auto const& internals = *rare_data->attached_internals;

    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)                                                 \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) {                                          \
        GC::RootVector<GC::Ref<DOM::Element>> elements;                                                              \
        if (auto element = internals.get_the_attribute_associated_element(state_or_property, internals.attribute())) \
            elements.append(*element);                                                                               \
        return elements;                                                                                             \
    }
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)      \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) \
        return internals.get_the_attribute_associated_elements(state_or_property, internals.attribute());
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    return {};
}

#define __ENUMERATE_ARIA_ROLE(name, attribute) \
    static_assert(to_underlying(DOM::RustFFI::AriaRole::name) == to_underlying(ARIA::Role::name));
ENUMERATE_ARIA_ROLES
#undef __ENUMERATE_ARIA_ROLE

static u8 raw_aria_role(Optional<ARIA::Role> role)
{
    return role.has_value() ? to_underlying(*role) : DOM::RustFFI::ARIA_ROLE_NONE;
}

// NB: libweb_rust works out the default ARIA role, see Rust/src/html/aria_role.rs.
Optional<ARIA::Role> HTMLElement::default_role() const
{
    auto role = DOM::RustFFI::AriaRole::alert;
    if (!DOM::RustFFI::rust_html_element_default_role(this, &role))
        return {};
    return static_cast<ARIA::Role>(role);
}

u8 HTMLElement::rust_aria_step(DOM::Node* node, DOM::RustFFI::AriaStep step)
{
    auto const& element = as<DOM::Element>(*node);
    switch (step) {
    case DOM::RustFFI::AriaStep::RoleOrDefault:
        return raw_aria_role(element.role_or_default());
    case DOM::RustFFI::AriaStep::AccessibleNameIsEmpty:
        return element.accessible_name(element.document()).value().is_empty();
    case DOM::RustFFI::AriaStep::IsCustom:
        return element.is_custom();
    case DOM::RustFFI::AriaStep::DefaultSemanticsRole: {
        auto const& html_element = as<HTMLElement>(element);
        auto role = html_element.internal_content_attribute(ARIA::AttributeNames::role);
        if (!role.has_value())
            return DOM::RustFFI::ARIA_ROLE_NOT_IN_MAP;
        return raw_aria_role(html_element.role_from_role_value(role, RoleSource::DefaultSemantics));
    }
    case DOM::RustFFI::AriaStep::HyperlinkHrefIsEmpty:
        return element.hyperlink_href().is_empty();
    case DOM::RustFFI::AriaStep::RoleFromRoleAttribute:
        return raw_aria_role(element.role_from_role_attribute_value());
    case DOM::RustFFI::AriaStep::DefaultRole:
        return raw_aria_role(element.default_role());
    case DOM::RustFFI::AriaStep::AccessibleNameWithoutRoleIsEmpty:
        return element.accessible_name(element.document(), DOM::ShouldComputeRole::No).value().is_empty();
    case DOM::RustFFI::AriaStep::IsFocusable:
        return element.is_focusable();
    case DOM::RustFFI::AriaStep::HasGlobalAriaAttribute:
        return element.has_global_aria_attribute();
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-attachinternals
WebIDL::ExceptionOr<GC::Ref<ElementInternals>> HTMLElement::attach_internals()
{
    // 1. If this's is value is not null, then throw a "NotSupportedError" DOMException.
    if (is_value().has_value())
        return WebIDL::NotSupportedError::create("ElementInternals cannot be attached to a customized built-in element"_utf16);

    // 2. Let definition be the result of looking up a custom element definition given this's custom element registry,
    //    this's namespace, this's local name, and null.
    auto definition = look_up_a_custom_element_definition(custom_element_registry(), namespace_uri(), local_name(), {});

    // 3. If definition is null, then throw an "NotSupportedError" DOMException.
    if (!definition)
        return WebIDL::NotSupportedError::create("ElementInternals cannot be attached to an element that is not a custom element"_utf16);

    // 4. If definition's disable internals is true, then throw a "NotSupportedError" DOMException.
    if (definition->disable_internals())
        return WebIDL::NotSupportedError::create("ElementInternals are disabled for this custom element"_utf16);

    // 5. If this's attached internals is non-null, then throw an "NotSupportedError" DOMException.
    if (auto* rare_data = html_element_rare_data(); rare_data && rare_data->attached_internals)
        return WebIDL::NotSupportedError::create("ElementInternals already attached"_utf16);

    // 6. If this's custom element state is not "precustomized" or "custom", then throw a "NotSupportedError" DOMException.
    if (!first_is_one_of(custom_element_state(), DOM::CustomElementState::Precustomized, DOM::CustomElementState::Custom))
        return WebIDL::NotSupportedError::create("Custom element is in an invalid state to attach ElementInternals"_utf16);

    // 7. Set this's attached internals to a new ElementInternals instance whose target element is this.
    auto internals = ElementInternals::create(*this);

    ensure_html_element_rare_data().attached_internals = internals;

    // 8. Return this's attached internals.
    return { internals };
}

void HTMLElement::did_receive_focus()
{
    // NB: The images that use the image map of a focused area element paint its focus outline.
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    if (!first_is_one_of(content_editable_state(), ContentEditableState::True, ContentEditableState::PlaintextOnly))
        return;

    auto editing_host = document().editing_host_manager();
    editing_host->set_active_contenteditable_element(this);

    // Don't update the selection if we're already part of the active range.
    if (auto range = document().get_selection()->range()) {
        if (is_inclusive_ancestor_of(range->start_container()) || is_inclusive_ancestor_of(range->end_container()))
            return;
    }

    // AD-HOC: Place the cursor at the first valid caret position inside the editing host, matching other browsers:
    //         the start of the first non-whitespace text node, or before the first <br> when there is no text. This
    //         matters for editor frameworks (e.g. Draft.js) that only reconcile DOM mutations occurring inside their
    //         rendered leaf elements.
    DOM::Text* first_text = nullptr;
    for_each_in_inclusive_subtree_of_type<DOM::Text>([&](auto& node) {
        if (node.data().is_ascii_whitespace())
            return TraversalDecision::Continue;
        first_text = &node;
        return TraversalDecision::Break;
    });
    if (first_text) {
        editing_host->set_selection_anchor(*first_text, 0);
        return;
    }

    HTMLBRElement* first_br = nullptr;
    for_each_in_inclusive_subtree_of_type<HTMLBRElement>([&](auto& node) {
        first_br = &node;
        return TraversalDecision::Break;
    });
    if (first_br && first_br->parent()) {
        editing_host->set_selection_anchor(*first_br->parent(), first_br->index());
        return;
    }

    editing_host->set_selection_anchor(*this, 0);
}

void HTMLElement::did_lose_focus()
{
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    if (!first_is_one_of(content_editable_state(), ContentEditableState::True, ContentEditableState::PlaintextOnly))
        return;

    document().editing_host_manager()->set_active_contenteditable_element(nullptr);
}

// https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-remove-ext
void HTMLElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Element::removed_from(is_subtree_root, old_ancestor, old_root);

    // NB: Node::removed_from() performs steps 1 and 2, which fix up focus for all namespaces.

    // 3. If removedNode is an element whose namespace is the HTML namespace, and this standard defines HTML element
    //    removing steps for removedNode's local name, then run the corresponding HTML element removing steps given
    //    removedNode, isSubtreeRoot, and oldAncestor.
    // NB: This is done by overriding removed_from() in subclasses.

    // 4. If removedNode is a form-associated element with a non-null form owner and removedNode and its form owner are
    //    no longer in the same tree, then reset the form owner of removedNode.
    // FIXME: Follow the spec here.
    if (is_form_associated_element()) {
        DOM::RustFFI::rust_html_form_associated_element_was_removed(this);

        // The control took its constraints out of the form and fieldsets it was under, and they
        // answer for `:valid`/`:invalid` on behalf of what is left.
        if (old_ancestor && document().has_form_or_fieldset_element())
            CSS::Invalidation::invalidate_style_after_form_control_left(*old_ancestor);
    }

    // 5. If removedNode's popover attribute is not in the No Popover state, then run the hide popover algorithm given
    //    removedNode, false, false, false, true, and null.
    // OPTIMIZATION: The hide popover algorithm immediately returns for a hidden popover, so avoid parsing the
    //               attribute unless removal can actually hide it.
    // NB: libweb_rust runs the hide popover algorithm, see Rust/src/html/popover.rs.
    if (popover_visibility_state() == PopoverVisibilityState::Showing)
        DOM::RustFFI::rust_html_popover_removing_steps(this);

    // AD-HOC: Update inertness
    // NB: The topmost inert element of the removed subtree that has no inert attribute took its inertness from where it
    //     was, or from a modal dialog, which no longer blocks it. The removing steps of the document element find no
    //     HTML element above it either.
    if (is_inert() && !has_attribute(HTML::AttributeNames::inert) && !nearest_html_element_is_inert(parent_or_shadow_host_node()))
        update_inertness(*this, blocking_modal_dialog(document()));
}

// https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-move-ext
void HTMLElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Element::moved_from(is_subtree_root, old_ancestor);

    // 1. If movedNode is an element whose namespace is the HTML namespace, and this standard defines HTML element
    //    moving steps for movedNode's local name, then run the corresponding HTML element moving steps given
    //    movedNode, isSubtreeRoot, and oldAncestor.
    // NB: This is done by overriding moved_from() in subclasses.

    // 2. If movedNode is a form-associated element with a non-null form owner and movedNode and its form owner are no
    //    longer in the same tree, then reset the form owner of movedNode.
    // FIXME: Follow the spec here.
    if (is_form_associated_element()) {
        DOM::RustFFI::rust_html_form_associated_element_was_moved(this);

        // NB: A move can take the control out of a datalist or into one, which bars it from constraint validation, and
        //     its constraints move between forms and fieldsets like on a removal and an insertion.
        if (old_ancestor && document().has_form_or_fieldset_element())
            CSS::Invalidation::invalidate_style_after_form_control_left(*old_ancestor);
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
    }

    // AD-HOC: Update inertness
    // NB: The element's inertness follows the flat tree, where a slot can place it inside a modal dialog its DOM
    //     ancestors are outside of, so it is compared with what it should be rather than with its DOM parent's.
    if (!has_attribute(HTML::AttributeNames::inert)) {
        auto const* blocking_modal_dialog = HTMLElement::blocking_modal_dialog(document());
        if (is_inert() != should_be_inert(*this, blocking_modal_dialog))
            update_inertness(*this, blocking_modal_dialog);
    }
}

bool HTMLElement::draggable() const
{
    return DOM::RustFFI::rust_html_draggable(this);
}

bool HTMLElement::spellcheck() const
{
    return DOM::RustFFI::rust_html_spellcheck(this);
}

bool HTMLElement::writing_suggestions_are_false() const
{
    return DOM::RustFFI::rust_html_writing_suggestions_are_false(this);
}

HTMLElement::AutocorrectionState HTMLElement::used_autocorrection_state() const
{
    return DOM::RustFFI::rust_html_used_autocorrection_state(this);
}

WebIDL::UnsignedLong HTMLElement::computed_heading_level() const
{
    return DOM::RustFFI::rust_html_computed_heading_level(this);
}

// A user-agent shadow tree's inner elements share their default declarations, parsed once, but each
// holds its own copy: a declaration block is an element's own input, and one shared between elements
// would change every one of them at once while telling none. The element's copy is replaced only
// when the defaults it should hold differ from the ones it holds.
void HTMLElement::set_own_inline_style(DOM::Element& element, CSS::CSSStyleProperties const& defaults)
{
    // Every value change asks again, and nearly always the element holds the defaults already. The element's copy
    // shares the declarations it was given until either side changes, so sharing answers that without serializing.
    if (auto current = element.inline_style(); current && current->owner_node().has_value() && current->declaration_block().shares_declarations_with(defaults.declaration_block()))
        return;
    auto style = CSS::CSSStyleProperties::create_element_inline_style({ element });
    style->set_declarations_from(defaults);
    element.set_inline_style(style);
}

static GC::Ref<CSS::CSSStyleProperties> slider_track_style_without_native_appearance()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(R"~~~(
                block-size: 100%;
                margin-block-start: 0;
                border-radius: 0;
                background-color: gray;
            )~~~"sv);
    }
    return *style;
}

void HTMLElement::computed_properties_changed()
{
    // NB: libweb_rust keeps the shadow trees of progress and meter elements, see Rust/src/html/gauges.rs.
    if (!is<HTMLMeterElement>(*this) && !is<HTMLProgressElement>(*this))
        return;
    if (auto* slider_track = DOM::RustFFI::rust_html_slider_track(this))
        update_slider_track_style(static_cast<DOM::Element&>(*slider_track));
}

// NB: A details element gets the default summary of its internal shadow tree as it is prepared for style computation,
//     if it needs it then, see Rust/src/html/details.rs.
bool HTMLElement::needs_preparation_for_style_computation() const
{
    return is<HTMLDetailsElement>(*this);
}

void HTMLElement::prepare_for_style_computation()
{
    if (is<HTMLDetailsElement>(*this))
        DOM::RustFFI::rust_html_details_create_default_summary_if_needed(this);
}

void HTMLElement::update_slider_track_style(DOM::Element& slider_track) const
{
    auto style = computed_style();
    if (!style)
        return;

    if (style->appearance() != CSS::Appearance::None && !style->native_appearance_disabled())
        slider_track.set_inline_style(nullptr);
    else
        set_own_inline_style(slider_track, slider_track_style_without_native_appearance());
}

GC::Ptr<DOM::EventTarget> HTMLElement::global_event_handlers_to_event_target(Utf16FlyString const& event_name)
{
    // NB: The event handlers of the Window-reflecting body element event handler set on a body or frameset element,
    //     the one that document.body returns, are those of the window of its node document.
    // AD-HOC: This is the window of the node document even where that document is not active, which determining the
    //         target of an event handler has no target for.
    if ((is<HTMLBodyElement>(*this) || is<HTMLFrameSetElement>(*this)) && DOM::is_window_reflecting_body_element_event_handler(event_name))
        return document().window();
    return *this;
}

void assign_slottables_if_needed(HTMLSlotElement const& slot)
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(const_cast<HTMLSlotElement&>(slot).root()))
        shadow_root->assign_slottables_if_needed();
}

GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const& template_element)
{
    return static_cast<DOM::DocumentFragment&>(*DOM::RustFFI::rust_html_template_contents(&template_element));
}

}
