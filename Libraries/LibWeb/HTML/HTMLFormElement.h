/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Time.h>
#include <AK/Utf16View.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/POSTResource.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-method
#define ENUMERATE_FORM_METHOD_ATTRIBUTES          \
    __ENUMERATE_FORM_METHOD_ATTRIBUTE(get, GET)   \
    __ENUMERATE_FORM_METHOD_ATTRIBUTE(post, POST) \
    __ENUMERATE_FORM_METHOD_ATTRIBUTE(dialog, Dialog)

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-enctype
#define ENUMERATE_FORM_METHOD_ENCODING_TYPES                                                   \
    __ENUMERATE_FORM_METHOD_ENCODING_TYPE("application/x-www-form-urlencoded", FormUrlEncoded) \
    __ENUMERATE_FORM_METHOD_ENCODING_TYPE("multipart/form-data", FormData)                     \
    __ENUMERATE_FORM_METHOD_ENCODING_TYPE("text/plain", PlainText)

class HTMLFormElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLFormElement, HTMLElement);

public:
    virtual ~HTMLFormElement() override;

    Utf16String action_from_form_element(GC::Ref<HTMLElement> element) const;

    enum class MethodAttributeState {
#define __ENUMERATE_FORM_METHOD_ATTRIBUTE(_, state) state,
        ENUMERATE_FORM_METHOD_ATTRIBUTES
#undef __ENUMERATE_FORM_METHOD_ATTRIBUTE
    };

    MethodAttributeState method_state_from_form_element(GC::Ref<HTMLElement const> element) const;

    enum class EncodingTypeAttributeState {
#define __ENUMERATE_FORM_METHOD_ENCODING_TYPE(_, state) state,
        ENUMERATE_FORM_METHOD_ENCODING_TYPES
#undef __ENUMERATE_FORM_METHOD_ENCODING_TYPE
    };

    EncodingTypeAttributeState encoding_type_state_from_form_element(GC::Ref<HTMLElement> element) const;

    struct SubmitFormOptions {
        bool from_submit_binding = { false };
        UserNavigationInvolvement user_involvement = { UserNavigationInvolvement::None };
    };
    WebIDL::ExceptionOr<void> submit_form(GC::Ref<HTMLElement> submitter, SubmitFormOptions);
    WebIDL::ExceptionOr<void> implicitly_submit_form();

    void reset_form();

    // NOTE: This is for the JS bindings. Use submit_form instead.
    WebIDL::ExceptionOr<void> submit();

    // NOTE: This is for the JS bindings. Use submit_form instead.
    WebIDL::ExceptionOr<void> request_submit(GC::Ptr<Element> submitter);

    // NOTE: This is for the JS bindings. Use submit_form instead.
    void reset();

    void remove_past_names_of_associated_element(Badge<FormAssociatedElement>, HTMLElement&);

    GC::RootVector<GC::Ref<DOM::Element>> get_submittable_elements();

    GC::Ref<HTMLFormControlsCollection> elements() const;
    unsigned length() const;
    GC::Ptr<DOM::Element> item(size_t index) const;
    Variant<Empty, GC::Ref<DOM::Node>, GC::Ref<RadioNodeList>> named_item_or_radio_node_list(Utf16FlyString const& name) const;

    struct StaticValidationResult {
        bool result;
        GC::RootVector<GC::Ref<DOM::Element>> unhandled_invalid_controls;
    };

    StaticValidationResult statically_validate_constraints();
    bool interactively_validate_constraints();
    WebIDL::ExceptionOr<bool> check_validity();
    WebIDL::ExceptionOr<bool> report_validity();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-entry-list
    bool constructing_entry_list() const { return m_constructing_entry_list; }
    void set_constructing_entry_list(bool value) { m_constructing_entry_list = value; }

    void set_method(Utf16View);

    GC::Ref<DOM::DOMTokenList> rel_list();

    Utf16String action() const;
    void set_action(Utf16View);

    FormAssociatedElement* default_button() const;
    bool has_invalid_associated_element() const;
    void default_button_state_maybe_changed();
    void default_button_state_maybe_changed(DOM::Element&, bool was_default);

    RadioButtonGroupRegistry& ensure_radio_button_group_registry();

    // The form-associated elements whose form owner is this form and that are in its tree, in tree order, which the
    // caller reads while no form owner changes.
    // NB: libweb_rust keeps the list, see Rust/src/html/form_owner.rs.
    ReadonlySpan<GC::Member<DOM::Node>> associated_elements_in_tree_order() const;

private:
    explicit HTMLFormElement(DOM::RustMadePrefix);

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void inserted() override;

    // ^Bindings::Wrappable
    virtual bool is_supported_property_name(Utf16FlyString const&) const override;
    virtual Vector<Utf16FlyString> supported_property_names() const override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    ErrorOr<Utf16String> pick_an_encoding() const;

    ErrorOr<void> mutate_action_url(URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);
    ErrorOr<void> submit_as_entity_body(URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, EncodingTypeAttributeState encoding_type, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);
    void get_action_url(URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);
    ErrorOr<void> mail_with_headers(URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);
    ErrorOr<void> mail_as_body(URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, EncodingTypeAttributeState encoding_type, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);
    void plan_to_navigate_to(URL::URL url, DocumentResource post_resource, GC::RootVector<XHR::FormDataEntry> entry_list, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);

    size_t number_of_fields_blocking_implicit_submission() const;
    void update_default_button_state_for_style(DOM::Element* element_with_known_previous_state, bool previous_state);

    bool m_firing_submission_events { false };

    // https://html.spec.whatwg.org/multipage/forms.html#locked-for-reset
    bool m_locked_for_reset { false };

    GC::Ptr<RadioButtonGroupRegistry> m_radio_button_group_registry;

    GC::Weak<HTMLElement> m_default_button_for_style_invalidation;
    bool m_default_button_for_style_invalidation_initialized { false };

    // https://html.spec.whatwg.org/multipage/forms.html#past-names-map
    struct PastNameEntry {
        GC::Ptr<DOM::Node const> node;
        MonotonicTime insertion_time;

        void visit_edges(GC::Cell::Visitor& visitor)
        {
            visitor.visit(node);
        }
    };
    HashMap<Utf16FlyString, PastNameEntry> mutable m_past_names_map;

    GC::Ptr<HTMLFormControlsCollection> mutable m_elements;

    bool m_constructing_entry_list { false };

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation
    // Each form element has a planned navigation, which is either null or a task; when the form is first created,
    // its planned navigation must be set to null.
    GC::Ptr<Task const> m_planned_navigation;

    GC::Ptr<DOM::DOMTokenList> m_rel_list;
};

}
