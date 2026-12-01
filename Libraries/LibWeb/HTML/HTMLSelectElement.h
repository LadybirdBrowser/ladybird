/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/AutocompleteElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLOptionsCollection.h>
#include <LibWebCommon/HTML/SelectItem.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class WEB_API HTMLSelectElement final
    : public HTMLElement
    , public AutocompleteElement {
    WEB_WRAPPABLE(HTMLSelectElement, HTMLElement);
    AUTOCOMPLETE_ELEMENT(HTMLElement, HTMLSelectElement);

public:
    virtual ~HTMLSelectElement() override;

    GC::Ptr<HTMLOptionsCollection> const& options() const;

    WebIDL::UnsignedLong length();
    WebIDL::ExceptionOr<void> set_length(WebIDL::UnsignedLong);
    HTMLOptionElement* item(WebIDL::UnsignedLong index);
    HTMLOptionElement* named_item(Utf16String const& name);
    WebIDL::ExceptionOr<void> add(HTMLOptionOrOptGroupElement element, NullableHTMLElementOrElementIndex before = { Empty {} });
    WebIDL::ExceptionOr<void> set_value_of_indexed_property(u32, Optional<GC::Ref<DOM::Element>>);
    void remove();
    void remove(WebIDL::Long);

    GC::Ref<DOM::HTMLCollection> selected_options();
    GC::Ref<DOM::HTMLCollection> selected_options() const { return const_cast<HTMLSelectElement*>(this)->selected_options(); }

    bool is_open() const { return m_is_open; }
    void set_is_open(bool);

    WebIDL::ExceptionOr<void> show_picker();

    Vector<GC::Root<HTMLOptionElement>> list_of_options() const;

    // ^EventTarget
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-select-element
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    virtual bool is_focusable() const override;

    virtual Optional<ARIA::Role> default_role() const override;

    virtual bool has_activation_behavior() const override;
    virtual void activation_behavior(DOM::Event const&) override;

    virtual void inserted() override;

    void did_select_item(Optional<u32> const& id);

    // https://html.spec.whatwg.org/multipage/form-elements.html#selectedness-setting-algorithm
    // NB: Returns whether the selectedness changed, in which case the select's selectedcontent was also updated.
    bool update_selectedness() { return DOM::RustFFI::rust_html_select_update_selectedness(this); }

    // NB: The steps that libweb_rust has C++ take for the rendering of a select element and of its options, see
    //     Rust/src/html/select.rs and Rust/src/html/option.rs.
    void select_step(DOM::RustFFI::SelectStep);
    static void option_step(HTMLOptionElement&, DOM::RustFFI::OptionStep);
    static void update_option_selection_label(HTMLOptionElement&);

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element:clone-an-option-into-a-selectedcontent
    static WebIDL::ExceptionOr<void> maybe_clone_option_into_selectedcontent(HTMLOptionElement&);
    // https://html.spec.whatwg.org/multipage/form-elements.html#clone-an-option-into-a-selectedcontent
    static WebIDL::ExceptionOr<void> clone_option_into_selectedcontent(HTMLOptionElement&, HTMLSelectedContentElement&);

    void clone_selected_option_into_select_button();

    // https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
    bool renders_as_list_box() const;
    void list_box_options_did_change();
    bool handle_list_box_key(UIEvents::KeyCode, u32 modifiers);

    bool user_validity() const { return m_select_core.user_validity; }
    void set_user_validity(bool);

    // https://html.spec.whatwg.org/multipage/form-elements.html#placeholder-label-option
    HTMLOptionElement* placeholder_label_option() const;

    // https://html.spec.whatwg.org/multipage/form-elements.html#select-enabled-selectedcontent
    GC::Ptr<HTMLSelectedContentElement> enabled_selectedcontent() const;

    // https://html.spec.whatwg.org/multipage/form-elements.html#clear-a-select%27s-non-primary-selectedcontent-elements
    void clear_non_primary_selectedcontent();

    // https://html.spec.whatwg.org/multipage/form-elements.html#update-a-select%27s-selectedcontent
    WebIDL::ExceptionOr<void> update_selectedcontent();

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element%3Asuffering-from-being-missing
    virtual bool suffering_from_being_missing() const override;

    virtual bool is_mutable() const override;

private:
    explicit HTMLSelectElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;

    // ^DOM::Element
    virtual i32 default_tab_index_value() const override;

    virtual void computed_properties_changed() override;

    virtual void children_changed(ChildrenChangedMetadata const&) override;

    void show_the_picker_if_applicable();

    void create_shadow_tree_if_needed();
    // https://html.spec.whatwg.org/multipage/form-elements.html#send-select-update-notifications
    void send_select_update_notifications();

    u32 display_size() const { return DOM::RustFFI::rust_html_select_display_size(this); }

    static void update_option_list_box_label(HTMLOptionElement&);
    static void update_option_label_sizer_text(HTMLOptionElement&);

    // NB: libweb_rust keeps the count of the selected options and the user validity here, at a fixed offset that
    //     HTMLSelectElement.cpp asserts.
    DOM::RustFFI::SelectCore m_select_core { 0, false };

    mutable GC::Ptr<HTMLOptionsCollection> m_options;
    GC::Ptr<DOM::HTMLCollection> m_selected_options;
    bool m_is_open { false };
    Vector<GC::Ref<HTMLOptionElement>> m_select_item_option_elements;
    GC::Ptr<DOM::Element> m_inner_text_element;
    GC::Ptr<DOM::Element> m_selected_label_element;
    GC::Ptr<DOM::Element> m_label_sizer_element;
    GC::Ptr<DOM::Element> m_chevron_icon_element;
    bool m_chevron_icon_hidden { false };

    void create_list_box_shadow_tree(DOM::ShadowRoot&);
    void update_list_box();
    void handle_list_box_mousedown(UIEvents::MouseEvent&);
    void choose_list_box_row(size_t index, bool extend);

    GC::Ptr<DOM::Element> m_list_box_element;
    GC::Ptr<HTMLSlotElement> m_list_box_slot;
    Vector<GC::Ref<HTMLOptionElement>> m_list_box_options;
    Optional<size_t> m_list_box_anchor_index;
    Optional<size_t> m_list_box_focus_index;
    bool m_list_box_update_queued { false };
};

GC::Ptr<HTMLSelectElement> get_nearest_ancestor_select(DOM::Element&);
GC::Ptr<HTMLSelectElement const> get_nearest_ancestor_select(DOM::Element const&);

}
