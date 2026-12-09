/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLDataListElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLHRElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/HTML/SelectTypeAhead.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

// Whether getClientRects() answers any rect for the element.
static bool has_client_rects(DOM::Element const& element)
{
    bool has_rects = false;
    DOM::RustFFI::rust_dom_element_client_rects(&element, &has_rects, [](void* has_rects, CSSPixelRect) { *static_cast<bool*>(has_rects) = true; });
    return has_rects;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
void option_set_selected(HTMLOptionElement& option, bool selected)
{
    DOM::RustFFI::rust_html_option_set_selected(&option, selected);
}

// NB: Keep the element from growing.
static_assert(sizeof(HTMLSelectElement) == 256);

HTMLSelectElement::HTMLSelectElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: libweb_rust finds the SelectCore of a select element right after its bases, see Rust/src/html/select.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLSelectElement, m_select_core) == sizeof(DOM::RustFFI::HTMLElementPrefix));
#pragma GCC diagnostic pop
}

HTMLSelectElement::~HTMLSelectElement() = default;

// `:user-valid` and `:user-invalid` turn on the first time the user has interacted with the
// control, which no attribute and no value says. The style engine is told what the element now
// holds rather than asking.
void HTMLSelectElement::set_user_validity(bool flag)
{
    if (m_select_core.user_validity == flag)
        return;
    m_select_core.user_validity = flag;
    CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

void HTMLSelectElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_inner_text_element);
    visitor.visit(m_selected_label_element);
    visitor.visit(m_label_sizer_element);
    visitor.visit(m_chevron_icon_element);
    visitor.visit(m_select_item_option_elements);
    if (m_list_box_state) {
        visitor.visit(m_list_box_state->element);
        visitor.visit(m_list_box_state->slot);
        visitor.visit(m_list_box_state->options);
    }
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
HTMLOptionElement* select_item(HTMLSelectElement const& select, WebIDL::UnsignedLong index)
{
    return static_cast<HTMLOptionElement*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_select_item(&select, index)));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-option-list
Vector<GC::Root<HTMLOptionElement>> HTMLSelectElement::list_of_options() const
{
    // NB: libweb_rust walks the tree for the list, see Rust/src/html/select.rs.
    DOM::RootedNodeList options;
    DOM::RustFFI::rust_html_select_list_of_options(this, &options.core());
    Vector<GC::Root<HTMLOptionElement>> list;
    list.ensure_capacity(options.nodes().size());
    for (auto option : options.nodes())
        list.unchecked_append(GC::make_root(as<HTMLOptionElement>(*option)));
    return list;
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
i32 HTMLSelectElement::default_tab_index_value() const
{
    // See the base function for the spec comments.
    return 0;
}

void HTMLSelectElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    // NB: The insertion, removing and moving steps of each option run the selectedness setting algorithm when the list
    //     of options gains or loses it, so the select only builds its list box rows again. Those show the label of
    //     each optgroup child too, even one with no options.
    if (metadata.type != ChildrenChangedMetadata::Type::Mutation)
        list_box_options_did_change();
}

Optional<ARIA::Role> HTMLSelectElement::default_role() const
{
    // https://www.w3.org/TR/html-aria/#el-select-multiple-or-size-greater-1
    if (has_attribute(AttributeNames::multiple))
        return ARIA::Role::listbox;
    if (auto size_string = get_attribute(HTML::AttributeNames::size); size_string.has_value()) {
        if (auto size = size_string->to_number<int>(); size.has_value() && *size > 1)
            return ARIA::Role::listbox;
    }
    // https://www.w3.org/TR/html-aria/#el-select
    return ARIA::Role::combobox;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#send-select-update-notifications
void HTMLSelectElement::send_select_update_notifications()
{
    // To send select update notifications for a select element element, queue an element task on
    // the user interaction task source given element to run these steps:
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines perform these steps synchronously after changing the selection.

    // 1. Set the select element's user validity to true.
    m_select_core.user_validity = true;

    // AD-HOC: Setting the user validity changes which of the :user-valid and :user-invalid pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    // 2. Run update a select's selectedcontent given element.
    DOM::RustFFI::rust_html_select_update_selectedcontent(this);

    // 4. Fire an event named input at element, with the bubbles and composed attributes initialized to true.
    auto input_event = DOM::Event::create(HTML::relevant_settings_object(*this), HTML::EventNames::input);
    input_event->set_bubbles(true);
    input_event->set_composed(true);
    dispatch_event(input_event);

    // 5. Fire an event named change at element, with the bubbles attribute initialized to true.
    auto change_event = DOM::Event::create(HTML::relevant_settings_object(*this), HTML::EventNames::change);
    change_event->set_bubbles(true);
    dispatch_event(*change_event);
}

void HTMLSelectElement::set_is_open(bool open)
{
    if (open == m_is_open)
        return;

    forget_type_ahead();
    m_is_open = open;
    CSS::Invalidation::invalidate_style_after_select_open_state_change(*this, open);
}

bool HTMLSelectElement::has_activation_behavior() const
{
    return true;
}

// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
void HTMLSelectElement::show_the_picker_if_applicable()
{
    // FIXME: Deduplicate with HTMLInputElement
    // To show the picker, if applicable for a select element element:

    // 1. If element's relevant global object does not have transient activation, then return.
    auto& relevant_global = relevant_window(*this);
    if (!relevant_global.has_transient_activation())
        return;

    // 2. If element is not mutable, then return.
    if (!is_mutable())
        return;

    // 3. Consume user activation given element's relevant global object.
    relevant_global.consume_user_activation();

    // 4. If element does not support a picker, then return.
    // NB: Select elements always support a picker.

    // 5. If element is an input element and element's type attribute is in the File Upload state, then run these steps
    //    in parallel:
    // NB: Not applicable to select elements.

    // 6. Otherwise, the user agent should show the relevant user interface for selecting a value for element, in the
    //    way it normally would when the user interacts with the control.
    //    When showing such a user interface, it must respect the requirements stated in the relevant parts of the
    //    specification for how element behaves given its type attribute state. (For example, various sections describe
    //    restrictions on the resulting value string.)
    //    This step can have side effects, such as closing other pickers that were previously shown by this algorithm.
    //    (If this closes a file selection picker, then per the above that will lead to firing either input and change
    //    events, or a cancel event.)

    // Populate select items
    // NB: Each option item's ID is one past its index in m_select_item_option_elements.
    Vector<SelectItem> select_items;
    m_select_item_option_elements.clear();
    auto create_select_item_option = [&](HTMLOptionElement& option_element) {
        m_select_item_option_elements.append(option_element);
        return SelectItemOption { static_cast<u32>(m_select_item_option_elements.size()), option_selectedness(option_element), option_is_disabled(option_element), Infra::strip_and_collapse_whitespace(option_label(option_element)), option_value(option_element) };
    };
    for (auto const& child : children_as_vector()) {
        if (auto const* opt_group_element = as_if<HTMLOptGroupElement>(*child)) {
            if (!opt_group_element->has_attribute(Web::HTML::AttributeNames::hidden)) {
                Vector<SelectItemOption> option_group_items;
                for (auto const& child : opt_group_element->children_as_vector()) {
                    if (auto const& option_element = as_if<HTMLOptionElement>(*child)) {
                        if (!option_element->has_attribute(Web::HTML::AttributeNames::hidden))
                            option_group_items.append(create_select_item_option(*option_element));
                    }
                }
                auto label = opt_group_element->get_attribute(AttributeNames::label);
                select_items.append(SelectItemOptionGroup {
                    label.has_value() ? label.release_value() : Utf16String {},
                    move(option_group_items) });
            }
        }

        if (auto const& option_element = as_if<HTMLOptionElement>(*child)) {
            if (!option_element->has_attribute(Web::HTML::AttributeNames::hidden))
                select_items.append(create_select_item_option(*option_element));
        }

        if (auto const* hr_element = as_if<HTMLHRElement>(*child)) {
            if (!hr_element->has_attribute(Web::HTML::AttributeNames::hidden))
                select_items.append(SelectItemSeparator {});
        }
    }

    // Request select dropdown
    auto weak_element = GC::Weak<HTMLSelectElement> { *this };
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(this, &rect);
    auto navigable = document().navigable();
    auto position = navigable->to_page_position(Web::CSSPixelPoint { rect.x(), rect.bottom() });
    document().page().did_request_select_dropdown(weak_element, navigable->local_root()->id(), position, rect.width(), move(select_items));
    set_is_open(true);
}

// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
WebIDL::ExceptionOr<void> HTMLSelectElement::show_picker()
{
    // FIXME: Deduplicate with HTMLInputElement
    // The showPicker() method steps are:

    // 1. If this is not mutable, then throw an "InvalidStateError" DOMException.
    if (!is_mutable())
        return WebIDL::InvalidStateError::create("Element is not mutable"_utf16);

    // 2. If this's relevant settings object's origin is not same origin with this's relevant settings object's top-level origin,
    //    and this is a select element, then throw a "SecurityError" DOMException.
    if (!relevant_settings_object(*this).origin().is_same_origin(relevant_settings_object(*this).top_level_origin.value())) {
        return WebIDL::SecurityError::create("Cross origin pickers are not allowed"_utf16);
    }

    // 3. If this's relevant global object does not have transient activation, then throw a "NotAllowedError" DOMException.
    auto* relevant_window = as_if<Window>(*document().relevant_global_event_target());
    if (!relevant_window || !relevant_window->has_transient_activation()) {
        return WebIDL::NotAllowedError::create("Too long since user activation to show picker"_utf16);
    }

    // 4. If this is a select element, and this is not being rendered, then throw a "NotSupportedError" DOMException.
    // NB: This treats an element outside a display: none subtree as being rendered, without forcing layout.
    if (!meets_focusable_area_rendering_requirements())
        return WebIDL::NotSupportedError::create("Element is not being rendered"_utf16);

    // 5. Show the picker, if applicable, for this.
    show_the_picker_if_applicable();
    return {};
}

void HTMLSelectElement::activation_behavior(DOM::Event const& event)
{
    // NB: A list box shows its options in place, and is interacted with there.
    if (renders_as_list_box())
        return;
    if (event.is_trusted())
        show_the_picker_if_applicable();
}

void HTMLSelectElement::did_select_item(Optional<u32> const& id)
{
    set_is_open(false);

    if (!id.has_value())
        return;

    for (auto const& option_element : list_of_options())
        option_set_selected(*option_element, false);

    if (*id >= 1 && *id <= m_select_item_option_elements.size())
        option_set_selected(*m_select_item_option_elements[*id - 1], true);

    clone_selected_option_into_select_button();
    send_select_update_notifications();
}

void HTMLSelectElement::inserted()
{
    Base::inserted();
    create_shadow_tree_if_needed();
}

void HTMLSelectElement::select_step(DOM::RustFFI::SelectStep step)
{
    switch (step) {
    case DOM::RustFFI::SelectStep::SelectionChanged:
        clone_selected_option_into_select_button();
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
        return;
    case DOM::RustFFI::SelectStep::SizeAttributeChanged:
    case DOM::RustFFI::SelectStep::MultipleAttributeChanged:
        break;
    }

    // NB: The size and multiple attributes decide whether the select renders as a drop-down box or a list box.
    if (shadow_root() && renders_as_list_box() != !!list_box_element()) {
        // The removed slot and the options manually assigned to it would otherwise keep each other alive.
        if (m_list_box_state && m_list_box_state->slot)
            DOM::RustFFI::rust_html_slot_assign(m_list_box_state->slot.ptr(), {});
        shadow_root()->remove_all_children();
        m_inner_text_element = nullptr;
        m_selected_label_element = nullptr;
        m_label_sizer_element = nullptr;
        m_chevron_icon_element = nullptr;
        m_chevron_icon_hidden = false;
        if (m_list_box_state) {
            m_list_box_state->element = nullptr;
            m_list_box_state->slot = nullptr;
        }
        for (auto& option : list_of_options()) {
            if (option->shadow_root())
                option->set_shadow_root(nullptr);
            option_core(*option).label_sizer_text = nullptr;
        }
        if (m_list_box_state) {
            m_list_box_state->options.clear();
            m_list_box_state->anchor_index = {};
            m_list_box_state->focus_index = {};
        }
        populate_shadow_tree();
    } else if (step == DOM::RustFFI::SelectStep::SizeAttributeChanged && list_box_element()) {
        update_list_box();
    }
}

void HTMLSelectElement::option_step(HTMLOptionElement& option, DOM::RustFFI::OptionStep step)
{
    switch (step) {
    case DOM::RustFFI::OptionStep::SelectednessChangedToFalse:
    case DOM::RustFFI::OptionStep::SelectednessChangedToTrue: {
        auto selected = step == DOM::RustFFI::OptionStep::SelectednessChangedToTrue;
        CSS::Invalidation::invalidate_style_after_option_selected_state_change(option, selected);
        // The accessibility tree reports this state, with nothing else about the element changing.
        auto& document = option.document();
        if (document.page().accessibility_interested())
            document.invalidate_cached_accessibility_data(option);
        document.bump_option_selectedness_version();
        return;
    }
    case DOM::RustFFI::OptionStep::LabelChanged:
        update_option_selection_label(option);
        return;
    case DOM::RustFFI::OptionStep::SelectChanged: {
        auto* new_select = as_if<HTMLSelectElement>(option_cached_nearest_ancestor_select(option));
        if (option.shadow_root() && (!new_select || !new_select->renders_as_list_box()))
            option.set_shadow_root(nullptr);
        update_option_label_sizer_text(option);
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

void HTMLSelectElement::update_option_selection_label(HTMLOptionElement& option)
{
    auto* select = as_if<HTMLSelectElement>(option_cached_nearest_ancestor_select(option));
    if (select)
        select->list_box_options_did_change();
    if (option_selectedness(option)) {
        if (auto* select_element = option.first_ancestor_of_type<HTMLSelectElement>())
            select_element->clone_selected_option_into_select_button();
    }
    update_option_label_sizer_text(option);
}

void HTMLSelectElement::update_option_list_box_label(HTMLOptionElement& option)
{
    auto text = Infra::strip_and_collapse_whitespace(option_label(option));
    if (auto root = option.shadow_root()) {
        auto& label_text = as<DOM::Text>(*root->first_child());
        if (label_text.data() != text)
            label_text.set_data(text);
        return;
    }

    auto root = DOM::ShadowRoot::create(option.document(), option, DOM::ShadowRootMode::Closed);
    root->set_user_agent_internal(true);
    option.set_shadow_root(root);
    MUST(root->append_child(option.document().create_text_node(move(text))));
}

void HTMLSelectElement::update_option_label_sizer_text(HTMLOptionElement& option)
{
    GC::Ptr<DOM::Element> label_sizer;
    if (auto* select = as_if<HTMLSelectElement>(option_cached_nearest_ancestor_select(option)))
        label_sizer = select->m_label_sizer_element;

    auto& label_sizer_text_member = option_core(option).label_sizer_text;
    auto label_sizer_text = as_if<DOM::Text>(label_sizer_text_member.ptr());
    if (label_sizer_text && (!label_sizer || !label_sizer_text->parent() || label_sizer_text->parent()->parent() != label_sizer.ptr())) {
        if (auto* row = label_sizer_text->parent())
            row->remove();
        label_sizer_text_member = nullptr;
        label_sizer_text = nullptr;
    }
    if (!label_sizer)
        return;

    auto text = option_label(option);
    if (text.is_empty()) {
        if (label_sizer_text) {
            if (auto* row = label_sizer_text->parent())
                row->remove();
            label_sizer_text_member = nullptr;
        }
        return;
    }

    // NB: Nonempty labels have a block row, with the same inherited white-space as the selected label.
    if (label_sizer_text) {
        if (label_sizer_text->data() != text)
            label_sizer_text->set_data(text);
        return;
    }
    auto row = DOM::create_element(option.document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    auto new_text = option.document().create_text_node(move(text));
    label_sizer_text_member = new_text.ptr();
    MUST(row->append_child(new_text));
    MUST(label_sizer->append_child(*row));
}

void HTMLSelectElement::computed_properties_changed()
{
    if (!m_chevron_icon_element)
        return;

    // Hide chevron icon when appearance is none
    auto style = computed_style();
    VERIFY(style);
    // NB: This runs while the style engine's records are applied, and rewriting the shadow tree's declarations then
    //     makes the records of its elements stale. So they are only written when appearance flips.
    bool hide_chevron_icon = style->appearance() == CSS::Appearance::None;
    if (hide_chevron_icon == m_chevron_icon_hidden)
        return;
    m_chevron_icon_hidden = hide_chevron_icon;
    if (hide_chevron_icon) {
        MUST(m_chevron_icon_element->style()->set_property(CSS::PropertyID::Display, "none"_utf16));
        MUST(m_inner_text_element->style()->set_property(CSS::PropertyID::MarginInlineEnd, "0"_utf16));
    } else {
        MUST(m_chevron_icon_element->style()->set_property(CSS::PropertyID::Display, "block"_utf16));
        MUST(m_inner_text_element->style()->set_property(CSS::PropertyID::MarginInlineEnd, "20px"_utf16));
    }
}

void HTMLSelectElement::create_shadow_tree_if_needed()
{
    if (shadow_root())
        return;

    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    // The slot of a list box is assigned manually. A drop-down box has no slot.
    shadow_root->set_slot_assignment(DOM::SlotAssignmentMode::Manual);
    set_shadow_root(shadow_root);

    populate_shadow_tree();
}

void HTMLSelectElement::populate_shadow_tree()
{
    auto shadow_root = this->shadow_root();
    VERIFY(shadow_root);
    VERIFY(!shadow_root->has_children());

    if (renders_as_list_box()) {
        create_list_box_shadow_tree(*shadow_root);
        return;
    }

    auto border = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    border->set_attribute_value(HTML::AttributeNames::style, R"~~~(
        display: flex;
        align-items: center;
        height: 100%;
        position: relative;
    )~~~"_utf16);
    MUST(shadow_root->append_child(border));

    m_inner_text_element = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    m_inner_text_element->set_attribute_value(HTML::AttributeNames::style, R"~~~(
        flex: 1;
        min-width: 0;
        overflow: clip;
        text-overflow: inherit;
        margin-inline-end: 20px;
    )~~~"_utf16);
    MUST(border->append_child(*m_inner_text_element));

    m_selected_label_element = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    m_selected_label_element->set_attribute_value(HTML::AttributeNames::style, R"~~~(
        overflow: clip;
        text-overflow: inherit;
    )~~~"_utf16);
    MUST(m_inner_text_element->append_child(*m_selected_label_element));

    // NB: The label sizer holds the label of every option in its own block row, without taking up any block size or
    //     being painted. It gives the select enough inline size for its widest option, so choosing another option
    //     does not resize it. It floats so that its rows never give the select a baseline, even when no option is selected.
    m_label_sizer_element = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    m_label_sizer_element->set_attribute_value(HTML::AttributeNames::style, R"~~~(
        float: inline-start;
        block-size: 0;
        overflow: clip;
        visibility: hidden;
    )~~~"_utf16);
    MUST(m_inner_text_element->append_child(*m_label_sizer_element));
    for (auto const& option : list_of_options())
        update_option_label_sizer_text(*option);

    // NB: The chevron icon is positioned out of flow so that the label is the wrapper's only flex item, keeping the
    //     baseline of the select derived from the label text. The label's margin-inline-end reserves its space.
    m_chevron_icon_element = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    m_chevron_icon_element->set_attribute_value(HTML::AttributeNames::style, R"~~~(
        display: block;
        position: absolute;
        inset-inline-end: 0;
        top: calc(50% - 8px);
        width: 16px;
        height: 16px;
    )~~~"_utf16);

    auto chevron_svg_element = DOM::create_element(document(), SVG::TagNames::svg, Namespace::SVG).release_value_but_fixme_should_propagate_errors();
    chevron_svg_element->set_attribute_value(SVG::AttributeNames::xmlns, Namespace::SVG.to_utf16_string());
    chevron_svg_element->set_attribute_value(SVG::AttributeNames::viewBox, "0 0 24 24"_utf16);
    MUST(m_chevron_icon_element->append_child(chevron_svg_element));

    auto chevron_path_element = DOM::create_element(document(), SVG::TagNames::path, Namespace::SVG).release_value_but_fixme_should_propagate_errors();
    chevron_path_element->set_attribute_value(SVG::AttributeNames::fill, "currentcolor"_utf16);
    chevron_path_element->set_attribute_value(SVG::AttributeNames::d, "M7.41,8.58L12,13.17L16.59,8.58L18,10L12,16L6,10L7.41,8.58Z"_utf16);
    MUST(chevron_svg_element->append_child(chevron_path_element));

    MUST(border->append_child(*m_chevron_icon_element));

    clone_selected_option_into_select_button();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#clone-selected-option-into-select-button
void HTMLSelectElement::clone_selected_option_into_select_button()
{
    // To clone selected option into select button, given a select element select:

    if (!m_selected_label_element)
        return;

    // 1. Let option be the first element of select's option list whose selectedness is set to true,
    //    if such an element exists; otherwise null.
    auto const* option = static_cast<HTMLOptionElement const*>(DOM::RustFFI::rust_html_select_first_selected_option(this));

    // 2. Let text be the empty string.
    Utf16String text;

    // 3. If option is not null, then set text to option's label.
    if (option)
        text = option_label(*option);

    // 4. Set select's select fallback button text to text.
    // NB: An empty label still takes up a line, as other engines show it, so the select keeps its block size and
    //     baseline. A zero width space gives it that line.
    if (text.is_empty())
        text = Utf16String::from_code_point(0x200B);
    m_selected_label_element->string_replace_all(move(text));
}

bool HTMLSelectElement::is_focusable() const
{
    return enabled() && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:concept-fe-mutable
bool HTMLSelectElement::is_mutable() const
{
    // A select element that is not disabled is mutable.
    return enabled();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#option-element-nearest-ancestor-select
GC::Ptr<HTMLSelectElement> get_nearest_ancestor_select(DOM::Element& element)
{
    // 1. Let ancestorOptgroup be null.
    GC::Ptr<HTMLOptGroupElement> ancestor_optgroup;

    // 2. For each ancestor of element's ancestors, in reverse tree order:
    for (auto* ancestor = element.parent(); ancestor; ancestor = ancestor->parent()) {
        // 1. If ancestor is a datalist, hr, or option element, then return null.
        if (is<HTMLDataListElement>(*ancestor)
            || is<HTMLHRElement>(*ancestor)
            || is<HTMLOptionElement>(*ancestor))
            return nullptr;

        // 2. If ancestor is an optgroup element:
        if (auto* optgroup_element = as_if<HTMLOptGroupElement>(*ancestor)) {
            // 1. If ancestorOptgroup is not null, then return null.
            if (ancestor_optgroup)
                return nullptr;

            // 2. Set ancestorOptgroup to ancestor.
            ancestor_optgroup = optgroup_element;
        }

        // 3. If ancestor is a select, then return ancestor.
        if (auto* select_element = as_if<HTMLSelectElement>(*ancestor))
            return select_element;
    }

    // 3. Return null.
    return nullptr;
}

GC::Ptr<HTMLSelectElement const> get_nearest_ancestor_select(DOM::Element const& element)
{
    return get_nearest_ancestor_select(const_cast<DOM::Element&>(element));
}

static constexpr double list_box_row_height_in_em = 1.2;

// https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
bool HTMLSelectElement::renders_as_list_box() const
{
    // A select element whose multiple attribute is present, or whose display size is greater than 1, is expected to
    // render as a multi-select list box.
    return has_attribute(AttributeNames::multiple) || display_size() > 1;
}

void HTMLSelectElement::create_list_box_shadow_tree(DOM::ShadowRoot& shadow_root)
{
    if (!m_list_box_state)
        m_list_box_state = make<ListBoxState>();
    auto& list_box = *m_list_box_state;
    list_box.element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(shadow_root.append_child(*list_box.element));
    list_box.slot = as<HTMLSlotElement>(*MUST(DOM::create_element(document(), TagNames::slot, Namespace::HTML)));
    MUST(list_box.element->append_child(*list_box.slot));

    auto mousedown_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*this), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event* event) {
        if (!event)
            return;
        if (auto mouse_event = UIEvents::mouse_event_attributes(*event); mouse_event.has_value())
            self.handle_list_box_mousedown(*event, *mouse_event);
    }));
    list_box.element->add_event_listener(UIEvents::EventNames::mousedown, DOM::IDLEventListener::create(mousedown_callback), {});

    update_list_box();
}

void HTMLSelectElement::list_box_options_did_change()
{
    // NB: The rows are built again once for any number of changes made to the options before the next task, so that
    //     inserting the options of a long list one by one does not build its rows over and over.
    if (!list_box_element() || m_list_box_state->update_queued)
        return;
    m_list_box_state->update_queued = true;
    queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // NB: The element keeps its list box state until it dies, once it has allocated it.
        self.m_list_box_state->update_queued = false;
        if (self.m_list_box_state->element)
            self.update_list_box();
    }));
}

void HTMLSelectElement::update_list_box()
{
    VERIFY(list_box_element());
    auto& list_box = *m_list_box_state;

    auto rows = max(display_size(), 1u);
    list_box.element->set_attribute_value(HTML::AttributeNames::style, Utf16String::formatted("block-size: {}em; overflow-x: hidden; overflow-y: auto;", rows * list_box_row_height_in_em));

    // NB: The rows are built again whenever the options change, so the anchor and focus of a range selection are kept
    //     on the options they were on, as long as those still have a row.
    auto option_at = [&](Optional<size_t> index) -> GC::Ptr<HTMLOptionElement> {
        if (!index.has_value() || *index >= list_box.options.size())
            return nullptr;
        return list_box.options[*index];
    };
    auto anchor_option = option_at(list_box.anchor_index);
    auto focus_option = option_at(list_box.focus_index);

    list_box.options.clear();
    list_box.anchor_index = {};
    list_box.focus_index = {};
    GC::RootVector<GC::Ref<DOM::Node>> assigned;
    auto append_option = [&](HTMLOptionElement& option) {
        update_option_list_box_label(option);
        list_box.options.append(option);
    };
    for (auto& child : children_as_vector()) {
        if (auto* option = as_if<HTMLOptionElement>(*child)) {
            assigned.append(*option);
            append_option(*option);
        } else if (auto* separator = as_if<HTMLHRElement>(*child)) {
            assigned.append(*separator);
        } else if (auto* group = as_if<HTMLOptGroupElement>(*child)) {
            assigned.append(*group);
            group->for_each_in_subtree_of_type<HTMLOptionElement>([&](auto& option) {
                if (option_cached_nearest_ancestor_select(option) == this)
                    append_option(option);
                return TraversalDecision::SkipChildrenAndContinue;
            });
        }
    }
    DOM::RustFFI::rust_html_slot_assign(list_box.slot.ptr(), assigned.span());

    auto index_of = [&](GC::Ptr<HTMLOptionElement> option) -> Optional<size_t> {
        if (!option)
            return {};
        return list_box.options.find_first_index_if([&](auto const& entry) { return entry == option; });
    };
    list_box.anchor_index = index_of(anchor_option);
    list_box.focus_index = index_of(focus_option);
}

void HTMLSelectElement::handle_list_box_mousedown(DOM::Event const& event, UIEvents::MouseEventData const& mouse_event)
{
    if (mouse_event.button != 0 || !is_mutable())
        return;

    auto* node = as_if<DOM::Node>(event.target().ptr());
    while (node && node != this && !is<HTMLOptionElement>(*node))
        node = node->parent();
    if (!node || node == this || !list_box_element())
        return;
    auto& list_box = *m_list_box_state;
    if (list_box.update_queued)
        update_list_box();

    auto index = list_box.options.find_first_index_if([&](auto const& option) { return option.ptr() == node; });
    if (!index.has_value() || option_is_disabled(*list_box.options[*index]))
        return;

    // NB: Pressing an option chooses it. In a multiple select, a press with Ctrl or Cmd held toggles the option, and a
    //     press with Shift held chooses the options from the last one pressed up to this one.
    bool const multiple = has_attribute(AttributeNames::multiple);
    bool const toggle = multiple && (mouse_event.ctrl_key() || mouse_event.meta_key());
    if (!toggle) {
        choose_list_box_row(*index, multiple && mouse_event.shift_key());
        return;
    }

    auto& option = list_box.options[*index];
    option_set_selected(*option, !option_selectedness(*option));
    list_box.anchor_index = *index;
    list_box.focus_index = *index;
    send_select_update_notifications();
}

void HTMLSelectElement::choose_list_box_row(size_t index, bool extend)
{
    auto& list_box = *m_list_box_state;
    auto options = list_of_options();
    Vector<bool> was_selected;
    for (auto const& option : options)
        was_selected.append(option_selectedness(*option));

    // NB: Set the selectedness and dirtiness of each option directly, then run the selectedness setting algorithm
    //     once, instead of letting every option ask for a reset.
    auto set_selectedness = [](HTMLOptionElement& option, bool selected) {
        DOM::RustFFI::rust_html_option_choose(&option, selected);
    };
    for (auto const& option : options)
        set_selectedness(*option, false);
    if (extend && list_box.anchor_index.has_value()) {
        auto first = min(*list_box.anchor_index, index);
        auto last = max(*list_box.anchor_index, index);
        for (size_t i = first; i <= last; ++i) {
            if (!option_is_disabled(*list_box.options[i]))
                set_selectedness(*list_box.options[i], true);
        }
    } else {
        set_selectedness(*list_box.options[index], true);
        list_box.anchor_index = index;
    }
    update_selectedness();
    list_box.focus_index = index;
    HTML::ScrollIntoViewOptions scroll_options;
    scroll_options.block = Bindings::ScrollLogicalPosition::Nearest;
    scroll_options.inline_ = Bindings::ScrollLogicalPosition::Nearest;
    list_box.options[index]->scroll_into_view(scroll_options, nullptr);

    bool changed = false;
    for (size_t i = 0; i < options.size(); ++i) {
        if (option_selectedness(*options[i]) != was_selected[i])
            changed = true;
    }
    if (changed)
        send_select_update_notifications();
}

// NB: Only the focused select takes typed keys, so one type-ahead search serves every select, rather than each select
//     holding one of its own.
struct TypeAheadSearch {
    UniqueNodeID select;
    SelectTypeAhead search;
};

static TypeAheadSearch& type_ahead_search()
{
    static NeverDestroyed<TypeAheadSearch> search;
    return *search;
}

static SelectTypeAhead& type_ahead_of(HTMLSelectElement const& select)
{
    auto& search = type_ahead_search();
    if (search.select != select.unique_id())
        search = { select.unique_id(), {} };
    return search.search;
}

void HTMLSelectElement::forget_type_ahead() const
{
    if (type_ahead_search().select == unique_id())
        type_ahead_search() = {};
}

void HTMLSelectElement::did_lose_focus()
{
    HTMLElement::did_lose_focus();
    forget_type_ahead();
}

bool HTMLSelectElement::type_ahead(u32 code_point)
{
    if (!is_mutable() || is_open())
        return false;

    bool list_box = renders_as_list_box();
    if (list_box && !m_list_box_state)
        return false;
    // A keydown listener can replace the options before its default action runs.
    if (list_box && m_list_box_state->update_queued)
        update_list_box();
    auto collapsed_options = list_box ? Vector<GC::Root<HTMLOptionElement>> {} : list_of_options();
    size_t option_count = list_box ? m_list_box_state->options.size() : collapsed_options.size();
    auto option_at = [&](size_t i) -> HTMLOptionElement& {
        return list_box ? *m_list_box_state->options[i] : *collapsed_options[i];
    };
    Optional<size_t> current = list_box ? m_list_box_state->focus_index : Optional<size_t> {};
    if (!current.has_value()) {
        for (size_t i = 0; i < option_count; ++i) {
            if (option_selectedness(option_at(i))) {
                current = i;
                break;
            }
        }
    }
    auto match = type_ahead_of(*this).find(Utf16String::from_code_point(code_point), option_count, current, [&](size_t i) {
        auto& option = option_at(i);
        if (option_is_disabled(option) || (list_box && !has_client_rects(option)))
            return Utf16String {};
        return Infra::strip_and_collapse_whitespace(option_label(option));
    });
    if (!match.has_value())
        return true;
    if (list_box) {
        choose_list_box_row(*match, false);
    } else if (!option_selectedness(option_at(*match))) {
        option_set_selected(option_at(*match), true);
        clone_selected_option_into_select_button();
        send_select_update_notifications();
    }
    return true;
}

bool HTMLSelectElement::handle_list_box_key(UIEvents::KeyCode key, u32 modifiers)
{
    if (!m_list_box_state || m_list_box_state->options.is_empty() || !is_mutable())
        return false;
    auto& list_box = *m_list_box_state;
    if (modifiers != UIEvents::Mod_None && modifiers != UIEvents::Mod_Shift)
        return false;

    // NB: The keys move from the option last chosen, or from the first selected option.
    Optional<size_t> current = list_box.focus_index;
    if (!current.has_value()) {
        for (size_t i = 0; i < list_box.options.size(); ++i) {
            if (option_selectedness(*list_box.options[i])) {
                current = i;
                break;
            }
        }
    }

    auto is_choosable = [&](size_t i) {
        auto const& option = *list_box.options[i];
        return !option_is_disabled(option) && has_client_rects(option);
    };
    Optional<size_t> target;
    switch (key) {
    case UIEvents::KeyCode::Key_Down:
        for (size_t i = current.has_value() ? *current + 1 : 0; i < list_box.options.size(); ++i) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_Up:
        // NB: Without a current option, Up starts from the end of the list.
        for (size_t i = current.value_or(list_box.options.size()); i-- > 0;) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_Home:
        for (size_t i = 0; i < list_box.options.size(); ++i) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_End:
        for (size_t i = list_box.options.size(); i-- > 0;) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    default:
        return false;
    }

    if (target.has_value())
        choose_list_box_row(*target, has_attribute(AttributeNames::multiple) && modifiers == UIEvents::Mod_Shift);
    return true;
}

}
