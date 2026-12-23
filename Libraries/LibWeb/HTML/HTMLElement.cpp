/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/DOM/ContentVisibility.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Bindings/CSS.h>

namespace Web::HTML {

// NB: libweb_rust runs the steps of HTML elements, see Rust/src/html/html_element.rs.

// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
void click_element(HTMLElement& element)
{
    DOM::RustFFI::rust_html_element_click(&element);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner
HTMLFormElement* form_owner(HTMLElement const& element)
{
    return static_cast<HTMLFormElement*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_form_owner(&element)));
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
bool is_disabled_form_control(HTMLElement const& element)
{
    return DOM::RustFFI::rust_html_is_disabled_form_control(&element);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-mutable
bool is_mutable(HTMLElement const& element)
{
    return DOM::RustFFI::rust_html_is_mutable(&element);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
Utf16String form_value(HTMLElement const& element)
{
    if (auto raw = DOM::RustFFI::rust_html_optional_value(&element))
        return Utf16String::adopt_raw(raw);
    return {};
}

// https://w3c.github.io/webdriver/#dfn-clear-algorithm
void run_clear_algorithm(HTMLElement& element)
{
    DOM::RustFFI::rust_html_run_clear_algorithm(&element);
}

// https://html.spec.whatwg.org/multipage/rendering.html#button-layout
// https://html.spec.whatwg.org/multipage/rendering.html#the-button-element-2:button-layout-2
bool uses_button_layout(HTMLElement const& element)
{
    if (auto const* input = as_if<HTMLInputElement>(element))
        return input_has_type_fact(*input, DOM::RustFFI::INPUT_FACT_USES_BUTTON_LAYOUT);
    return element.is_html_button_element();
}

// https://drafts.csswg.org/css-ui/#devolvable
static bool input_element_is_devolvable_widget(HTMLInputElement const& input)
{
    switch (input_type_state(input)) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-text-entry-widget
    // An input element whose type attribute is in the Text, Telephone, URL, or Email state, is a devolvable widget.
    case InputTypeState::Text:
    case InputTypeState::Telephone:
    case InputTypeState::URL:
    case InputTypeState::Email:
    // An input element whose type attribute is in the Search state is a devolvable widget.
    case InputTypeState::Search:
    // An input element whose type attribute is in the Password state is a devolvable widget.
    case InputTypeState::Password:
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-domain-specific-widgets
    // An input element whose type attribute is in the Date state is a devolvable widget [...]
    // An input element whose type attribute is in the Month state is a devolvable widget [...]
    // An input element whose type attribute is in the Week state is a devolvable widget [...]
    // An input element whose type attribute is in the Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Local Date and Time state is a devolvable widget [...]
    // An input element whose type attribute is in the Number state is a devolvable widget [...]
    case InputTypeState::Date:
    case InputTypeState::Month:
    case InputTypeState::Week:
    case InputTypeState::Time:
    case InputTypeState::LocalDateAndTime:
    case InputTypeState::Number:
        return true;
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-file-upload-control
    // NB: Only the button of a file upload control uses button layout, so the control itself is not a devolvable
    //     widget.
    case InputTypeState::FileUpload:
        return false;
    default:
        // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
        // When an element uses button layout, it is a devolvable widget [...]
        return uses_button_layout(input);
    }
}

// https://drafts.csswg.org/css-ui/#devolvable
bool is_devolvable_widget(HTMLElement const& element)
{
    if (auto const* input = as_if<HTMLInputElement>(element))
        return input_element_is_devolvable_widget(*input);
    if (!has_category(element, DOM::RustFFI::HTML_ELEMENT_IS_DEVOLVABLE_WIDGET))
        return false;
    return !element.is_html_button_element() || element.associated_shadow_host_pseudo_element() != CSS::PseudoElement::WebkitSearchCancelButton;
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
        if (box && box->display().is_table_cell() && !(Layout::RustFFI::layout_row_flags(box->document_host(), Layout::Node::slot_id(box)) & static_cast<u32>(Layout::RustFFI::NodeFlag::IsMissingTableCell)))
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
void read_rendered_text_box(void const* read, DOM::Node* node, DOM::RustFFI::RenderedTextBox* rendered_box)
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
    set_flag(DOM::RustFFI::RENDERED_TEXT_BOX_ATOMIC_INLINE, Layout::RustFFI::layout_row_is_atomic_inline(layout_node->document_host(), Layout::Node::slot_id(layout_node)));
    if (layout_node->is_text_node()) {
        rendered_box->flags |= DOM::RustFFI::RENDERED_TEXT_BOX_TEXT;
        if (style_node.visibility() == CSS::Visibility::Visible && style_node.content_visibility() != CSS::ContentVisibility::Hidden) {
            rendered_box->text = Layout::RustFFI::layout_script_rendered_text(layout_node->document_host(), Layout::Node::slot_id(layout_node));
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
Utf16String get_the_text_steps(HTMLElement& element)
{
    // 1. If element is not being rendered or if the user agent is a non-CSS user agent, then return element's descendant text content.
    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout(DOM::UpdateLayoutReason::HTMLElementGetTheTextSteps);

    // INTEROP: Skipped contents of a content-visibility: hidden element have no rendered text, though they are not
    //          being rendered, in other engines too.
    if (DOM::is_in_content_visibility_hidden_skipped_contents(element))
        return {};

    if (!element.has_layout_box())
        return element.descendant_text_content();

    auto const* layout_node = element.layout_node(read);
    if (layout_node->content_visibility() == CSS::ContentVisibility::Hidden)
        return {};

    // NB: libweb_rust runs the remaining steps, see Rust/src/html/inner_text.rs.
    Layout::BegunRead const* begun_read = read;
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_get_the_text_steps(&element, begun_read, layout_node->is_inline_node()));
}

static bool any_ancestor_establishes_a_fixed_position_containing_block(Layout::NodeWithStyle const& node)
{
    return Layout::RustFFI::layout_row_any_ancestor_establishes_a_fixed_position_containing_block(node.document_host(), Layout::Node::slot_id(&node));
}

// https://drafts.csswg.org/cssom-view/#dom-htmlelement-scrollparent
GC::Ptr<DOM::Element> scroll_parent(HTMLElement const& element)
{
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    Layout::ForcedReadScope read { element.document() };
    const_cast<DOM::Document&>(element.document()).update_layout_if_needed_for_node(element, DOM::UpdateLayoutReason::HTMLElementScrollParent);

    // 1. If any of the following holds true, return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position containing block.
    if (!element.layout_node(read))
        return nullptr;
    if (element.is_document_element())
        return nullptr;
    if (element.is_html_body_element())
        return nullptr;
    bool const no_ancestor_establishes_a_fixed_position_containing_block = !any_ancestor_establishes_a_fixed_position_containing_block(*element.layout_node(read));
    if (element.layout_node(read)->is_fixed_position() && no_ancestor_establishes_a_fixed_position_containing_block)
        return nullptr;

    // 2. Let ancestor be the containing block of the element in the flat tree and repeat these substeps:
    auto ancestor = element.layout_node(read)->containing_block();
    while (ancestor) {
        // 1. If ancestor is the initial containing block, return the scrollingElement for the element’s document if it
        //    is not closed-shadow-hidden from the element, otherwise return null.
        if (ancestor->is_viewport()) {
            auto const scrolling_element = element.document().scrolling_element();
            if (scrolling_element && !scrolling_element->is_closed_shadow_hidden_from(element))
                return const_cast<DOM::Element*>(scrolling_element.ptr());
            return nullptr;
        }

        // 2. If ancestor is not closed-shadow-hidden from the element, and is a scroll container, terminate this
        //    algorithm and return ancestor.
        if ((ancestor->dom_node() && !ancestor->dom_node()->is_closed_shadow_hidden_from(element))
            && ancestor->is_scroll_container()) {
            return const_cast<DOM::Element*>(static_cast<DOM::Element const*>(ancestor->dom_node()));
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

bool run_offset_parent_step(void const* read, DOM::Node* node, DOM::RustFFI::OffsetParentStep step)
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
        return layout_node && Layout::RustFFI::layout_row_establishes_a_fixed_positioning_containing_block(layout_node->document_host(), Layout::Node::slot_id(layout_node));
    case DOM::RustFFI::OffsetParentStep::IsPositionedOrEstablishesAnAbsolutePositioningContainingBlock:
        return layout_node && (layout_node->is_positioned() || Layout::RustFFI::layout_row_establishes_an_absolute_positioning_containing_block(layout_node->document_host(), Layout::Node::slot_id(layout_node)));
    }
    VERIFY_NOT_REACHED();
}

void run_inertness_step(DOM::Node* node, DOM::RustFFI::InertnessStep step)
{
    switch (step) {
    case DOM::RustFFI::InertnessStep::PublishDomPaintFacts:
        node->publish_dom_paint_facts();
        return;
    case DOM::RustFFI::InertnessStep::KeyboardScrollEditabilityChanged:
        node->document().page().keyboard_scroll_editability_changed(as<DOM::Document>(*node));
        return;
    }
    VERIFY_NOT_REACHED();
}

// NB: Reports the problems with the constraints of the element to the user, as the report validity steps and the
//     interactive validation of the constraints of a form do.
bool show_validation_message(HTMLElement& element)
{
    auto* validation_anchor = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_face_validation_anchor(&element));
    auto& anchor = validation_anchor ? as<HTMLElement>(*validation_anchor) : element;
    if (!anchor.check_visibility({}))
        return false;
    DOM::RustFFI::rust_html_run_focusing_steps(&anchor, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    // A focus handler can hide the anchor. Keep the focus decision, and omit the prompt for the hidden field.
    if (!anchor.check_visibility({}))
        return true;
    DOM::web_dom_scroll_into_view(&anchor, nullptr, Bindings::ScrollBehavior::Instant, Bindings::ScrollLogicalPosition::Nearest, Bindings::ScrollLogicalPosition::Nearest);

    auto& document = anchor.document();
    auto navigable = document.navigable();
    if (!navigable || !document.is_fully_active() || !anchor.is_connected())
        return false;
    auto message = Utf16String::adopt_raw(DOM::RustFFI::rust_html_validation_message_to_show(&element));
    if (message.is_empty())
        return false;
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&anchor, &rect);
    auto position = navigable->to_page_position(CSSPixelPoint { rect.left(), rect.bottom() });
    document.page().client().page_did_show_validation_message(navigable->local_root()->id(), position, move(message));
    return true;
}

void assign_slottables_if_needed(HTMLSlotElement const& slot)
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(const_cast<HTMLSlotElement&>(slot).root()))
        shadow_root->assign_slottables_if_needed();
}

// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const& template_element)
{
    return static_cast<DOM::DocumentFragment&>(*DOM::RustFFI::rust_html_template_contents(&template_element));
}

}
