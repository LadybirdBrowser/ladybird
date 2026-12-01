/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/Runtime/NativeFunction.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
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
#include <LibWeb/HTML/HTMLSelectedContentElement.h>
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
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
void option_set_selected(HTMLOptionElement& option, bool selected)
{
    DOM::RustFFI::rust_html_option_set_selected(&option, selected);
}

HTMLSelectElement::HTMLSelectElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: libweb_rust finds the SelectCore of a select element right after its bases, see Rust/src/html/select.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLSelectElement, m_select_core) == sizeof(DOM::RustFFI::HTMLElementPrefix) + DOM::RustFFI::SELECT_AUTOCOMPLETE_ELEMENT_SIZE);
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
    visitor.visit(m_options);
    visitor.visit(m_selected_options);
    visitor.visit(m_inner_text_element);
    visitor.visit(m_selected_label_element);
    visitor.visit(m_label_sizer_element);
    visitor.visit(m_chevron_icon_element);
    visitor.visit(m_select_item_option_elements);
    visitor.visit(m_list_box_element);
    visitor.visit(m_list_box_slot);
    visitor.visit(m_list_box_options);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-options
GC::Ptr<HTMLOptionsCollection> const& HTMLSelectElement::options() const
{
    // The options IDL attribute must return an HTMLOptionsCollection rooted at the select node,
    // whose filter matches the elements in the list of options.
    if (!m_options) {
        m_options = HTMLOptionsCollection::create(const_cast<HTMLSelectElement&>(*this), GC::create_function(heap(), GC::captures(*this), [](HTMLSelectElement const& select, DOM::Element const& element) {
            auto const* maybe_option = as_if<HTML::HTMLOptionElement>(element);
            return maybe_option && option_cached_nearest_ancestor_select(*maybe_option) == &select;
        }));
    }
    return m_options;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
WebIDL::UnsignedLong HTMLSelectElement::length()
{
    // The length IDL attribute must return the number of nodes represented by the options collection. On setting, it must act like the attribute of the same name on the options collection.
    return const_cast<HTMLOptionsCollection&>(*options()).length();
}

WebIDL::ExceptionOr<void> HTMLSelectElement::set_length(WebIDL::UnsignedLong length)
{
    // On setting, it must act like the attribute of the same name on the options collection.
    return const_cast<HTMLOptionsCollection&>(*options()).set_length(length);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
HTMLOptionElement* HTMLSelectElement::item(WebIDL::UnsignedLong index)
{
    // The item(index) method must return the value returned by the method of the same name on the options collection, when invoked with the same argument.
    return as<HTMLOptionElement>(const_cast<HTMLOptionsCollection&>(*options()).item(index));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
HTMLOptionElement* HTMLSelectElement::named_item(Utf16String const& name)
{
    // The namedItem(name) method must return the value returned by the method of the same name on the options collection, when invoked with the same argument.
    return as<HTMLOptionElement>(const_cast<HTMLOptionsCollection&>(*options()).named_item(name.utf16_view()));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-add
WebIDL::ExceptionOr<void> HTMLSelectElement::add(HTMLOptionOrOptGroupElement element, NullableHTMLElementOrElementIndex before)
{
    // Similarly, the add(element, before) method must act like its namesake method on that same options collection.
    TRY(const_cast<HTMLOptionsCollection&>(*options()).add(move(element), move(before)));

    update_selectedness(); // Not in spec

    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element:set-the-value-of-a-new-indexed-property
WebIDL::ExceptionOr<void> HTMLSelectElement::set_value_of_indexed_property(u32 n, Optional<GC::Ref<DOM::Element>> new_value)
{
    // When the user agent is to set the value of a new indexed property or set the value of an existing indexed property
    // for a select element, it must instead run the corresponding algorithm on the select element's options collection.
    TRY(const_cast<HTMLOptionsCollection&>(*options()).set_value_of_indexed_property(n, move(new_value)));

    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
void HTMLSelectElement::remove()
{
    // The remove() method must act like its namesake method on that same options collection when it has arguments,
    // and like its namesake method on the ChildNode interface implemented by the HTMLSelectElement ancestor interface Element when it has no arguments.
    ChildNode::remove_from_parent();
}

void HTMLSelectElement::remove(WebIDL::Long index)
{
    const_cast<HTMLOptionsCollection&>(*options()).remove(index);
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedoptions
GC::Ref<DOM::HTMLCollection> HTMLSelectElement::selected_options()
{
    // The selectedOptions IDL attribute must return an HTMLCollection rooted at the select node,
    // whose filter matches the elements in the list of options that have their selectedness set to true.
    if (!m_selected_options) {
        auto filter = GC::create_function(heap(), GC::captures(*this), [](HTMLSelectElement const& select, Element const& element) {
            auto const* maybe_option = as_if<HTML::HTMLOptionElement>(element);
            if (maybe_option && option_cached_nearest_ancestor_select(*maybe_option) == &select)
                return option_selectedness(*maybe_option);
            return false;
        });
        m_selected_options = DOM::HTMLCollection::create(*this, DOM::HTMLCollection::Scope::Descendants, filter, DOM::HTMLCollection::AttributeInvalidationType::None, DOM::HTMLCollection::Kind::SelectedOptions);
    }
    return *m_selected_options;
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
    MUST(update_selectedcontent());

    // 4. Fire an event named input at element, with the bubbles and composed attributes initialized to true.
    auto input_event = DOM::Event::create(HTML::relevant_global_object(*this), HTML::EventNames::input);
    input_event->set_bubbles(true);
    input_event->set_composed(true);
    dispatch_event(input_event);

    // 5. Fire an event named change at element, with the bubbles attribute initialized to true.
    auto change_event = DOM::Event::create(HTML::relevant_global_object(*this), HTML::EventNames::change);
    change_event->set_bubbles(true);
    dispatch_event(*change_event);
}

void HTMLSelectElement::set_is_open(bool open)
{
    if (open == m_is_open)
        return;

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
    auto rect = get_bounding_client_rect();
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
    auto* relevant_window = window_from_global_object(relevant_global_object(*this));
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
    case DOM::RustFFI::SelectStep::UpdateSelectedcontent:
        MUST(update_selectedcontent());
        return;
    case DOM::RustFFI::SelectStep::UpdateSelectedcontentAndSelectionChanged:
        MUST(update_selectedcontent());
        clone_selected_option_into_select_button();
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
        return;
    case DOM::RustFFI::SelectStep::SizeAttributeChanged:
    case DOM::RustFFI::SelectStep::MultipleAttributeChanged:
        break;
    }

    // NB: The size and multiple attributes decide whether the select renders as a drop-down box or a list box.
    if (shadow_root() && renders_as_list_box() != !!m_list_box_element) {
        set_shadow_root(nullptr);
        m_inner_text_element = nullptr;
        m_selected_label_element = nullptr;
        m_label_sizer_element = nullptr;
        m_chevron_icon_element = nullptr;
        m_chevron_icon_hidden = false;
        m_list_box_element = nullptr;
        m_list_box_slot = nullptr;
        for (auto& option : list_of_options()) {
            if (option->shadow_root())
                option->set_shadow_root(nullptr);
        }
        m_list_box_options.clear();
        m_list_box_anchor_index = {};
        m_list_box_focus_index = {};
        create_shadow_tree_if_needed();
    } else if (step == DOM::RustFFI::SelectStep::SizeAttributeChanged && m_list_box_element) {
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
    set_shadow_root(shadow_root);

    if (renders_as_list_box()) {
        create_list_box_shadow_tree(shadow_root);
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
    m_selected_label_element->string_replace_all(move(text));
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:clone-an-option-into-a-selectedcontent
WebIDL::ExceptionOr<void> HTMLSelectElement::maybe_clone_option_into_selectedcontent(HTMLOptionElement& option)
{
    // To maybe clone an option into selectedcontent, given an option option:

    // 1. Let select be option's option element nearest ancestor select.
    auto* select = as_if<HTMLSelectElement>(option_cached_nearest_ancestor_select(option));

    // 2. If all of the following conditions are true:
    //      - select is not null;
    //      - option's selectedness is true; and
    //      - select's enabled selectedcontent is not null,
    //    then run clone an option into a selectedcontent given option and select's enabled selectedcontent.
    if (select && option_selectedness(option)) {
        if (auto selectedcontent = select->enabled_selectedcontent())
            TRY(clone_option_into_selectedcontent(option, *selectedcontent));
    }

    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#clone-an-option-into-a-selectedcontent
WebIDL::ExceptionOr<void> HTMLSelectElement::clone_option_into_selectedcontent(HTMLOptionElement& option, HTMLSelectedContentElement& selectedcontent)
{
    // To clone an option into a selectedcontent, given an option element option and a selectedcontent element selectedcontent:

    // 1. Let documentFragment be a new DocumentFragment whose node document is option's node document.
    auto fragment = DOM::DocumentFragment::create(option.document());

    // 2. For each child of option's children:
    for (auto* child = option.first_child(); child; child = child->next_sibling()) {
        // 1. Let childClone be the result of running clone given child with subtree set to true.
        auto child_clone = TRY(child->clone_node(&option.document(), true));

        // 2. Append childClone to documentFragment.
        TRY(fragment->append_child(child_clone));
    }

    // 3. Replace all with documentFragment within selectedcontent.
    selectedcontent.replace_all(fragment);

    return {};
}

bool HTMLSelectElement::is_focusable() const
{
    return enabled() && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/form-elements.html#placeholder-label-option
HTMLOptionElement* HTMLSelectElement::placeholder_label_option() const
{
    // If a select element has a required attribute specified, and has a display size of 1;
    if (has_attribute(HTML::AttributeNames::required) && display_size() == 1) {
        // and if the value of the first option element in the select element's list of options (if any) is the empty
        // string, and that option element's parent node is the select element (and not an optgroup element), then that
        // option is the select element's placeholder label option.
        auto options = list_of_options();
        if (!options.is_empty()) {
            auto first_option_element = options[0];
            if (option_value(*first_option_element).is_empty() && first_option_element->parent() == this)
                return first_option_element;
        }
    }
    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#select-enabled-selectedcontent
GC::Ptr<HTMLSelectedContentElement> HTMLSelectElement::enabled_selectedcontent() const
{
    // To get a select's enabled selectedcontent given a select element select:

    // 1. If select has the multiple attribute, then return null.
    if (has_attribute(AttributeNames::multiple))
        return nullptr;

    // 2. Let selectedcontent be the first selectedcontent element descendant of select in tree order if any such
    //    element exists; otherwise return null.
    GC::Ptr<HTMLSelectedContentElement> selectedcontent;
    for_each_in_subtree_of_type<HTMLSelectedContentElement>([&](auto& element) {
        selectedcontent = const_cast<HTMLSelectedContentElement*>(&element);
        return TraversalDecision::Break;
    });
    if (!selectedcontent)
        return nullptr;

    // 3. If selectedcontent is disabled, then return null.
    if (selectedcontent->disabled())
        return nullptr;

    // 4. Return selectedcontent.
    return selectedcontent;
}

// https://html.spec.whatwg.org/multipage/form-elements.html#clear-a-select%27s-non-primary-selectedcontent-elements
void HTMLSelectElement::clear_non_primary_selectedcontent()
{
    // To clear a select's non-primary selectedcontent elements, given a select element select:

    // 1. Let passedFirstSelectedcontent be false.
    bool passed_first_selectedcontent = false;

    // 2. For each descendant of select's descendants in tree order that is a selectedcontent element:
    for_each_in_subtree_of_type<HTMLSelectedContentElement>([&](auto& element) {
        // 1. If passedFirstSelectedcontent is false, then set passedFirstSelectedcontent to true.
        if (!passed_first_selectedcontent)
            passed_first_selectedcontent = true;
        // 2. Otherwise, run clear a selectedcontent given descendant.
        else
            element.clear_selectedcontent();

        return TraversalDecision::Continue;
    });
}

// https://html.spec.whatwg.org/multipage/form-elements.html#update-a-select%27s-selectedcontent
WebIDL::ExceptionOr<void> HTMLSelectElement::update_selectedcontent()
{
    // To update a select's selectedcontent given a select element select:

    // 1. Let selectedcontent be the result of get a select's enabled selectedcontent given select.
    auto selectedcontent = enabled_selectedcontent();

    // 2. If selectedcontent is null, then return.
    if (!selectedcontent)
        return {};

    // 3. Let option be the first option in select's list of options whose selectedness is true,
    //    if any such option exists, otherwise null.
    GC::Ptr<HTML::HTMLOptionElement> option;
    for (auto const& candidate : list_of_options()) {
        if (option_selectedness(*candidate)) {
            option = candidate;
            break;
        }
    }

    // 4. If option is null, then run clear a selectedcontent given selectedcontent.
    if (!option) {
        selectedcontent->clear_selectedcontent();
        return {};
    }

    // 5. Otherwise, run clone an option into a selectedcontent given option and selectedcontent.
    TRY(clone_option_into_selectedcontent(*option, *selectedcontent));
    return {};
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element%3Asuffering-from-being-missing
bool HTMLSelectElement::suffering_from_being_missing() const
{
    // If the element has its required attribute specified, and either none of the option elements in the select element's list of options have their selectedness
    // set to true, or the only option element in the select element's list of options with its selectedness set to true is the placeholder label option, then the element is suffering from being
    // missing.
    auto selected_options = this->selected_options();
    return has_attribute(HTML::AttributeNames::required) && (selected_options->length() == 0 || (selected_options->length() == 1 && selected_options->item(0) == placeholder_label_option()));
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
    m_list_box_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(shadow_root.append_child(*m_list_box_element));
    shadow_root.set_slot_assignment(DOM::SlotAssignmentMode::Manual);
    m_list_box_slot = as<HTMLSlotElement>(*MUST(DOM::create_element(document(), TagNames::slot, Namespace::HTML)));
    MUST(m_list_box_element->append_child(*m_list_box_slot));

    auto mousedown_function = JS::NativeFunction::create(
        HTML::relevant_realm(*this), GC::create_function<JS::ThrowCompletionOr<JS::Value>(JS::VM&)>(GC::Heap::the(), GC::captures(*this), [](auto& self, JS::VM& vm) {
            auto event = vm.argument(0).is_object()
                ? Bindings::impl_from<UIEvents::MouseEvent>(&vm.argument(0).as_object())
                : nullptr;
            if (event)
                self.handle_list_box_mousedown(*event);
            return JS::js_undefined();
        }),
        1, Utf16FlyString {}, &HTML::relevant_realm(*this));
    auto mousedown_callback = GC::Heap::the().allocate<WebIDL::CallbackType>(*mousedown_function, HTML::relevant_realm(*this));
    m_list_box_element->add_event_listener(UIEvents::EventNames::mousedown, DOM::IDLEventListener::create(mousedown_callback), {});

    update_list_box();
}

void HTMLSelectElement::list_box_options_did_change()
{
    // NB: The rows are built again once for any number of changes made to the options before the next task, so that
    //     inserting the options of a long list one by one does not build its rows over and over.
    if (!m_list_box_element || m_list_box_update_queued)
        return;
    m_list_box_update_queued = true;
    queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.m_list_box_update_queued = false;
        if (self.m_list_box_element)
            self.update_list_box();
    }));
}

void HTMLSelectElement::update_list_box()
{
    VERIFY(m_list_box_element);

    auto rows = max(display_size(), 1u);
    m_list_box_element->set_attribute_value(HTML::AttributeNames::style, Utf16String::formatted("block-size: {}em; overflow-x: hidden; overflow-y: auto;", rows * list_box_row_height_in_em));

    // NB: The rows are built again whenever the options change, so the anchor and focus of a range selection are kept
    //     on the options they were on, as long as those still have a row.
    auto option_at = [&](Optional<size_t> index) -> GC::Ptr<HTMLOptionElement> {
        if (!index.has_value() || *index >= m_list_box_options.size())
            return nullptr;
        return m_list_box_options[*index];
    };
    auto anchor_option = option_at(m_list_box_anchor_index);
    auto focus_option = option_at(m_list_box_focus_index);

    m_list_box_options.clear();
    m_list_box_anchor_index = {};
    m_list_box_focus_index = {};
    GC::RootVector<GC::Ref<DOM::Node>> assigned;
    auto append_option = [&](HTMLOptionElement& option) {
        update_option_list_box_label(option);
        m_list_box_options.append(option);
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
    DOM::RustFFI::rust_html_slot_assign(m_list_box_slot.ptr(), assigned.span());

    auto index_of = [&](GC::Ptr<HTMLOptionElement> option) -> Optional<size_t> {
        if (!option)
            return {};
        return m_list_box_options.find_first_index_if([&](auto const& entry) { return entry == option; });
    };
    m_list_box_anchor_index = index_of(anchor_option);
    m_list_box_focus_index = index_of(focus_option);
}

void HTMLSelectElement::handle_list_box_mousedown(UIEvents::MouseEvent& event)
{
    if (event.button() != 0 || !is_mutable())
        return;

    auto* node = as_if<DOM::Node>(event.target().ptr());
    while (node && node != this && !is<HTMLOptionElement>(*node))
        node = node->parent();
    if (!node || node == this || !m_list_box_element)
        return;
    if (m_list_box_update_queued)
        update_list_box();

    auto index = m_list_box_options.find_first_index_if([&](auto const& option) { return option.ptr() == node; });
    if (!index.has_value() || option_is_disabled(*m_list_box_options[*index]))
        return;

    // NB: Pressing an option chooses it. In a multiple select, a press with Ctrl or Cmd held toggles the option, and a
    //     press with Shift held chooses the options from the last one pressed up to this one.
    bool const multiple = has_attribute(AttributeNames::multiple);
    bool const toggle = multiple && (event.ctrl_key() || event.meta_key());
    if (!toggle) {
        choose_list_box_row(*index, multiple && event.shift_key());
        return;
    }

    auto& option = m_list_box_options[*index];
    option_set_selected(*option, !option_selectedness(*option));
    m_list_box_anchor_index = *index;
    m_list_box_focus_index = *index;
    send_select_update_notifications();
}

void HTMLSelectElement::choose_list_box_row(size_t index, bool extend)
{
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
    if (extend && m_list_box_anchor_index.has_value()) {
        auto first = min(*m_list_box_anchor_index, index);
        auto last = max(*m_list_box_anchor_index, index);
        for (size_t i = first; i <= last; ++i) {
            if (!option_is_disabled(*m_list_box_options[i]))
                set_selectedness(*m_list_box_options[i], true);
        }
    } else {
        set_selectedness(*m_list_box_options[index], true);
        m_list_box_anchor_index = index;
    }
    update_selectedness();
    m_list_box_focus_index = index;
    Bindings::ScrollIntoViewOptions scroll_options;
    scroll_options.block = Bindings::ScrollLogicalPosition::Nearest;
    scroll_options.inline_ = Bindings::ScrollLogicalPosition::Nearest;
    m_list_box_options[index]->scroll_into_view(scroll_options, nullptr);

    bool changed = false;
    for (size_t i = 0; i < options.size(); ++i) {
        if (option_selectedness(*options[i]) != was_selected[i])
            changed = true;
    }
    if (changed)
        send_select_update_notifications();
}

bool HTMLSelectElement::handle_list_box_key(UIEvents::KeyCode key, u32 modifiers)
{
    if (m_list_box_options.is_empty() || !is_mutable())
        return false;
    if (modifiers != UIEvents::Mod_None && modifiers != UIEvents::Mod_Shift)
        return false;

    // NB: The keys move from the option last chosen, or from the first selected option.
    Optional<size_t> current = m_list_box_focus_index;
    if (!current.has_value()) {
        for (size_t i = 0; i < m_list_box_options.size(); ++i) {
            if (option_selectedness(*m_list_box_options[i])) {
                current = i;
                break;
            }
        }
    }

    auto is_choosable = [&](size_t i) {
        auto const& option = *m_list_box_options[i];
        return !option_is_disabled(option) && !option.get_client_rects().is_empty();
    };
    Optional<size_t> target;
    switch (key) {
    case UIEvents::KeyCode::Key_Down:
        for (size_t i = current.has_value() ? *current + 1 : 0; i < m_list_box_options.size(); ++i) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_Up:
        // NB: Without a current option, Up starts from the end of the list.
        for (size_t i = current.value_or(m_list_box_options.size()); i-- > 0;) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_Home:
        for (size_t i = 0; i < m_list_box_options.size(); ++i) {
            if (is_choosable(i)) {
                target = i;
                break;
            }
        }
        break;
    case UIEvents::KeyCode::Key_End:
        for (size_t i = m_list_box_options.size(); i-- > 0;) {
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
