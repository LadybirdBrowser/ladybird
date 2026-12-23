/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Utf16StringBuilder.h>
#include <LibGC/RootHashTable.h>
#include <LibGC/RootVector.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/ContentVisibility.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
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
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

struct HTMLElement::RareData final : DOM::Element::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ptr<DOM::NodeList> labels;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    // NB: Only elements whose internals set an ARIA attribute have one, so it is a block of its own.
    OwnPtr<OrderedHashMap<Utf16FlyString, Utf16String>> internal_content_attribute_map;
};

void HTMLElement::RareData::visit_edges(Cell::Visitor& visitor)
{
    DOM::Element::RareData::visit_edges(visitor);
    visitor.visit(labels);
}

OwnPtr<DOM::Node::RareData> HTMLElement::create_rare_data() const
{
    // NB: Many elements have rare data only for their class list or pseudo-elements, so it fits a 128-byte allocation.
#if ARCH(X86_64)
    static_assert(sizeof(RareData) <= 128);
#endif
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

    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-select-element
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    if (is<HTMLSelectElement>(*this))
        return enabled() && meets_focusable_area_rendering_requirements();

    // NB: Whether dialog elements are generally focusable is up to the user agent, see the dialog focusing steps. They
    //     are focusable areas wherever they meet the rendering requirements.
    if (is<HTMLDialogElement>(*this))
        return meets_focusable_area_rendering_requirements();

    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // NB: A navigable container is a focusable area.
    if (is<HTMLFrameElement>(*this) || is<HTMLIFrameElement>(*this) || is<HTMLObjectElement>(*this))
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
        return DOM::RustFFI::rust_html_area_has_rendered_associated_image(this);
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
Utf16String HTMLElement::get_the_text_steps()
{
    // 1. If element is not being rendered or if the user agent is a non-CSS user agent, then return element's descendant text content.
    Layout::ForcedReadScope read { document() };
    document().update_layout(DOM::UpdateLayoutReason::HTMLElementGetTheTextSteps);

    // INTEROP: Skipped contents of a content-visibility: hidden element have no rendered text, though they are not
    //          being rendered, in other engines too.
    if (DOM::is_in_content_visibility_hidden_skipped_contents(*this))
        return {};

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
        return layout_node && Layout::RustFFI::layout_row_establishes_a_fixed_positioning_containing_block(layout_node->document_host(), Layout::Node::slot_id(layout_node));
    case DOM::RustFFI::OffsetParentStep::IsPositionedOrEstablishesAnAbsolutePositioningContainingBlock:
        return layout_node && (layout_node->is_positioned() || Layout::RustFFI::layout_row_establishes_an_absolute_positioning_containing_block(layout_node->document_host(), Layout::Node::slot_id(layout_node)));
    }
    VERIFY_NOT_REACHED();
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
            previous_read_write_states->append({ element, CSS::StyleEngineFFI::style_engine_element_matches_state(&element, CSS::StyleEngineFFI::FfiStateFact::ReadWrite) });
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
                CSS::StyleEngineFFI::style_engine_record_element_state_moved(state.element.ptr(), CSS::StyleEngineFFI::FfiStateFact::ReadWrite, state.value);
        }
    } else if (name == HTML::AttributeNames::inert) {
        // NB: libweb_rust updates the inertness, see Rust/src/html/inertness.rs.
        DOM::RustFFI::rust_html_update_inertness(this, DOM::RustFFI::InertnessUpdate::InertAttributeChanged);
    } else if (name == HTML::AttributeNames::inputmode) {
        // NB: The input mode of the focused area is part of the input method state, which asks the UI for a keyboard.
        if (document().focused_area().ptr() == this)
            document().page().client().page_did_change_input_method_context();
    }

    // 1. If namespace is not null, or localName is not the name of an event handler content attribute on element, then return.
    if (!namespace_.has_value() && name.view().starts_with(u"on"sv))
        element_event_handler_attribute_changed(name, value);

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

void HTMLElement::rust_inertness_step(DOM::Node* node, DOM::RustFFI::InertnessStep step)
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

    DOM::RustFFI::rust_html_update_inertness(this, DOM::RustFFI::InertnessUpdate::InsertedOrMoved);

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
        labels = DOM::NodeList::create_live(*this, DOM::RustFFI::CollectionScope::Descendants, DOM::RustFFI::CollectionFilter::LabelsOfElement);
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
    // https://html.spec.whatwg.org/multipage/rendering.html#the-input-element-as-a-file-upload-control
    // NB: Only the button of a file upload control uses button layout, so the control itself is not a devolvable
    //     widget.
    case TypeAttributeState::FileUpload:
        return false;
    default:
        // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
        // When an element uses button layout, it is a devolvable widget [...]
        return input.uses_button_layout();
    }
}

Optional<Utf16String> HTMLElement::internal_content_attribute(Utf16FlyString const& name) const
{
    auto const* rare_data = html_element_rare_data();
    if (!rare_data || !rare_data->internal_content_attribute_map)
        return {};
    return rare_data->internal_content_attribute_map->get(name).copy();
}

void HTMLElement::set_internal_content_attribute(Utf16FlyString const& name, Optional<Utf16String> value)
{
    auto& internal_content_attribute_map = ensure_html_element_rare_data().internal_content_attribute_map;
    if (value.has_value()) {
        if (!internal_content_attribute_map)
            internal_content_attribute_map = make<OrderedHashMap<Utf16FlyString, Utf16String>>();
        internal_content_attribute_map->set(name, value.release_value());
    } else if (internal_content_attribute_map) {
        internal_content_attribute_map->remove(name);
    }

    // AD-HOC: A change to the internal content attribute map changes the default ARIA semantics of the element, so ask
    //         the client to rebuild the accessibility tree, as a DOM mutation does in the mutation_side_effects hook of
    //         DOM/Node.cpp.
    auto& page = document().page();
    if (page.accessibility_interested()) {
        // Default ARIA semantics can change the element's role, and so its descendants' roles, as its role attribute can.
        document().invalidate_cached_accessibility_data(*this, ARIA::AttributeNames::role);
        page.client().page_did_change_accessibility_tree();
    }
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
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)      \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) \
        return {};
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    // 2. If element's internal content attribute map[stateOrProperty] exists, then return it.
    // 3. Return the default value for stateOrProperty.
    // NB: The caller falls back to the default value when we return no value.
    return internal_content_attribute(state_or_property);
}

extern "C" {
// Defined in Bindings/Rust/src/html/element_internals.rs.
DOM::Element* web_html_element_internals_attr_associated_element(void* internals, FlatPtr content_attribute);
bool web_html_element_internals_attr_associated_elements(void* internals, FlatPtr content_attribute, GC::RootVector<GC::Ref<DOM::Element>>& elements, void (*append)(GC::RootVector<GC::Ref<DOM::Element>>&, DOM::Element&));

// Called by Bindings/Rust/src/html/element_internals.rs.
FlatPtr web_html_element_internal_content_attribute(HTMLElement const*, FlatPtr name);
void web_html_element_set_internal_content_attribute(HTMLElement*, FlatPtr name, FlatPtr value);

FlatPtr web_html_element_internal_content_attribute(HTMLElement const* element, FlatPtr name)
{
    auto value = element->internal_content_attribute(Utf16FlyString::from_raw(name));
    return value.has_value() ? value.release_value().into_raw() : 0;
}

void web_html_element_set_internal_content_attribute(HTMLElement* element, FlatPtr name, FlatPtr value)
{
    Optional<Utf16String> new_value;
    if (value)
        new_value = Utf16String::adopt_raw(value);
    element->set_internal_content_attribute(Utf16FlyString::from_raw(name), move(new_value));
}
}

// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
Optional<GC::RootVector<GC::Ref<DOM::Element>>> HTMLElement::default_aria_state_or_property_elements(Utf16FlyString const& state_or_property) const
{
    // NB: This is step 1 of the default ARIA state and property semantics of a custom element, for the states and
    //     properties that refer to elements.
    if (!is_custom())
        return {};

    // 1. If element's attached internals is non-null:
    auto* internals = DOM::RustFFI::rust_html_attached_internals(this);
    if (!internals)
        return {};

    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
    GC::RootVector<GC::Ref<DOM::Element>> elements;
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)                                                         \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) {                                                  \
        if (auto* element = web_html_element_internals_attr_associated_element(internals, state_or_property.raw_identity())) \
            elements.append(*element);                                                                                       \
        return elements;                                                                                                     \
    }
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
    auto append_element = [](GC::RootVector<GC::Ref<DOM::Element>>& elements, DOM::Element& element) { elements.append(element); };
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)                                                                     \
    if (state_or_property == ARIA::AttributeNames::referencing_attribute) {                                                              \
        if (!web_html_element_internals_attr_associated_elements(internals, state_or_property.raw_identity(), elements, append_element)) \
            return {};                                                                                                                   \
        return elements;                                                                                                                 \
    }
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
    case DOM::RustFFI::AriaStep::AccessibleNameWithoutRoleIsEmpty:
        return element.accessible_name(element.document(), DOM::ShouldComputeRole::No).value().is_empty();
    case DOM::RustFFI::AriaStep::IsFocusable:
        return element.is_focusable();
    case DOM::RustFFI::AriaStep::HasGlobalAriaAttribute:
        return element.has_global_aria_attribute();
    }
    VERIFY_NOT_REACHED();
}

void HTMLElement::did_receive_focus()
{
    // NB: The images that use the image map of a focused area element paint its focus outline.
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    if (auto* select = as_if<HTMLSelectElement>(*this))
        forget_select_type_ahead(*select);

    DOM::RustFFI::rust_html_editing_host_focus_changed(this, true);
}

void HTMLElement::did_lose_focus()
{
    if (is_html_area_element()) {
        HTMLImageElement::repaint_images_associated_with_area(*this);
        return;
    }

    DOM::RustFFI::rust_html_editing_host_focus_changed(this, false);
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
        // A form owner lives in the element's rare data. Only a form-associated
        // custom element also needs to update its disabled state here.
        if (rare_data() || is_form_associated_custom_element())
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

    // A removal can take away inherited inertness only from an inert element.
    if (is_inert())
        DOM::RustFFI::rust_html_update_inertness(this, DOM::RustFFI::InertnessUpdate::Removed);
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
    DOM::RustFFI::rust_html_update_inertness(this, DOM::RustFFI::InertnessUpdate::InsertedOrMoved);
}

bool HTMLElement::spellcheck() const
{
    return DOM::RustFFI::rust_html_spellcheck(this);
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
void HTMLElement::set_own_inline_style(DOM::Element& element, CSS::RustDeclarationBlock const& defaults)
{
    // Every value change asks again, and nearly always the element holds the defaults already. The element's copy
    // shares the declarations it was given until either side changes, so sharing answers that without serializing.
    if (auto const* current = element.inline_style_declarations(); current && defaults.shares_declarations_with(CSS::RustDeclarationBlock { CSS::Parser::ValueParserFFI::rust_declaration_block_retain(current) }))
        return;
    element.set_inline_style(CSS::CSSStyleProperties::create(element, defaults.share()));
}

static CSS::RustDeclarationBlock const& slider_track_style_without_native_appearance()
{
    static NeverDestroyed<CSS::RustDeclarationBlock> style { [] {
        CSS::Parser::ParsingParams parsing_params;
        parsing_params.rule_context.append(CSS::Parser::RuleContext::Style);
        return parse_css_property_declaration_block(parsing_params, uR"~~~(
                block-size: 100%;
                margin-block-start: 0;
                border-radius: 0;
                background-color: gray;
            )~~~"sv);
    }() };
    return *style;
}

void HTMLElement::computed_properties_changed()
{
    // NB: libweb_rust keeps the shadow tree of a select element, whose chevron icon is hidden where its appearance is
    //     none, see Rust/src/html/select_rendering.rs.
    if (auto* select = as_if<HTMLSelectElement>(*this)) {
        if (!select_core(*select).chevron_icon_element)
            return;
        auto style = computed_style();
        VERIFY(style);
        bool hide_chevron_icon = style->appearance() == CSS::Appearance::None;
        if (hide_chevron_icon != static_cast<bool>(select_core(*select).flags & DOM::RustFFI::SELECT_CHEVRON_ICON_HIDDEN))
            DOM::RustFFI::rust_html_select_appearance_changed(this, hide_chevron_icon);
        return;
    }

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
