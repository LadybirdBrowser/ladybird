/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16View.h>
#include <LibCore/Timer.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/AutocompleteElement.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class WEB_API HTMLTextAreaElement final
    : public HTMLElement
    , public FormAssociatedTextControlElement
    , public AutocompleteElement {
    WEB_WRAPPABLE(HTMLTextAreaElement, HTMLElement);
    AUTOCOMPLETE_ELEMENT(HTMLElement, HTMLTextAreaElement);

public:
    virtual ~HTMLTextAreaElement() override;

    Utf16FlyString type() const
    {
        return "textarea"_utf16_fly_string;
    }

    // ^EventTarget
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-textarea-element
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    virtual bool is_focusable() const override;

    virtual void did_lose_focus() override;
    virtual void did_receive_focus() override;

    virtual void clear_algorithm() override;

    virtual void inserted() override;
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    virtual void children_changed(ChildrenChangedMetadata const&) override;

    // NB: libweb_rust keeps the raw value and the API value, see Rust/src/html/text_area.rs.
    Utf16String value() const { return api_value(); }
    virtual Utf16String form_value() const override;

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-api-value-3
    Utf16String api_value() const;

    // NB: libweb_rust runs these for the element, see Rust/src/dom/hooks.rs.
    void run_text_area_step(DOM::RustFFI::TextAreaStep);

    bool user_validity() const { return has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY); }
    void set_user_validity(bool);

    WebIDL::Long max_length() const;

    WebIDL::UnsignedLong cols() const;
    WebIDL::UnsignedLong rows() const;

    // ^FormAssociatedTextControlElement
    virtual HTMLElement& text_control_to_html_element() override { return *this; }
    virtual void did_edit_text_node(Utf16FlyString const& input_type, Optional<Utf16String> const& data, Utf16View previous_value) override;
    void record_user_edit(Utf16View previous_value);
    virtual GC::Ptr<DOM::Element> text_control_scroll_container() override { return this; }

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-mutable
    virtual bool is_mutable() const override;

    GC::Ptr<DOM::Element> placeholder_element() { return m_placeholder_element; }
    GC::Ptr<DOM::Element const> placeholder_element() const { return m_placeholder_element; }

    Optional<Utf16String> placeholder_value() const;

private:
    explicit HTMLTextAreaElement(DOM::RustMadePrefix);

    virtual EventResult handle_return_key(Utf16FlyString const& ui_input_type) override;

    virtual void visit_edges(Cell::Visitor&) override;

    void set_raw_value(Utf16String);

    // ^DOM::Element
    virtual i32 default_tab_index_value() const override;

    void create_shadow_tree_if_needed();

    void handle_maxlength_attribute();

    void update_placeholder_visibility();

    // NB: libweb_rust finds this right after the bases of the element, see Rust/src/html/text_area.rs.
    DOM::RustFFI::TextAreaCore m_text_area_core {};

    GC::Ptr<DOM::Element> m_placeholder_element;
    GC::Ptr<DOM::Text> m_placeholder_text_node;

    GC::Ptr<DOM::Element> m_inner_text_element;

    // NB: A missing value means that no uncommitted user edit remains.
    Optional<Utf16String> m_value_before_first_user_edit;
};

}
