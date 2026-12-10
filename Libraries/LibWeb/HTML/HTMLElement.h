/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16View.h>
#include <LibWeb/Bindings/HTMLElement.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/HTMLOrSVGOrMathMLElement.h>
#include <LibWeb/HTML/TokenizedFeatures.h>

namespace Web::HTML {

// The categories of HTML elements that each class of nodes puts its elements in, by class id, a
// DOM::RustFFI::HTML_ELEMENT_* bit each. See Rust/src/dom/element_kind_facts.rs.
extern "C" WEB_API Array<u8, DOM::node_class_id_count> const ladybird_html_element_categories;

// https://html.spec.whatwg.org/multipage/interaction.html#attr-contenteditable
enum class ContentEditableState : u8 {
    True,
    False,
    PlaintextOnly,
    Inherit,
};

// NB: libweb_rust defines, allocates and destroys every element whose class is HTMLElement, see
//     Rust/src/dom/element_objects.rs. Its subclasses with members of their own C++ allocates.
class WEB_API AK_COMPACT_EMPTY_BASES HTMLElement
    : public DOM::Element
    , public HTML::GlobalEventHandlers
    , public HTML::HTMLOrSVGOrMathMLElement<HTMLElement>
    , public FormAssociatedElement {
    WEB_WRAPPABLE(HTMLElement, DOM::Element);

public:
    Optional<Utf16String> title() const { return attribute(HTML::AttributeNames::title); }

    virtual bool is_focusable() const override;
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-iscontenteditable
    bool is_content_editable() const { return is_editable_or_editing_host(); }
    ContentEditableState content_editable_state() const { return static_cast<ContentEditableState>(m_html_element_state & DOM::RustFFI::HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK); }

    Utf16String inner_text();
    void set_inner_text(Utf16View const&);

    int offset_top() const;
    int offset_left() const;
    int offset_width() const;
    int offset_height() const;
    GC::Ptr<Element> offset_parent() const;
    GC::Ptr<Element> scroll_parent() const;

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-click
    // NB: libweb_rust runs the steps, see Rust/src/html/html_element.rs.
    void click();

    // NB: libweb_rust implements these and the IDL attributes that read and write the content attributes they are
    //     built on, see Rust/src/html/html_element.rs.
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
    bool spellcheck() const;
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
    bool writing_suggestions_are_false() const;

    using AutocorrectionState = DOM::RustFFI::AutocorrectionState;
    // https://html.spec.whatwg.org/multipage/interaction.html#used-autocorrection-state
    AutocorrectionState used_autocorrection_state() const;

    enum class NotTrusted {
        No,
        Yes,
    };
    static bool fire_a_synthetic_pointer_event(Utf16FlyString const& type, DOM::Element& target, NotTrusted not_trusted, u32 modifiers = 0);

    // NB: A form-associated custom element is in the categories of form-associated elements but for that of
    //     autocapitalize-and-autocorrect inheriting elements, and its class is in none of them.
    // https://html.spec.whatwg.org/multipage/forms.html#form-associated-element
    bool is_form_associated_element() const { return has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_FORM_ASSOCIATED) || is_form_associated_custom_element(); }

    // https://html.spec.whatwg.org/multipage/forms.html#category-listed
    bool is_listed() const { return has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_LISTED) || is_form_associated_custom_element(); }

    // https://html.spec.whatwg.org/multipage/forms.html#category-submit
    bool is_submittable() const { return has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_SUBMITTABLE) || is_form_associated_custom_element(); }

    // https://html.spec.whatwg.org/multipage/forms.html#category-reset
    bool is_resettable() const { return has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_RESETTABLE) || is_form_associated_custom_element(); }

    // https://html.spec.whatwg.org/multipage/forms.html#category-autocapitalize
    bool is_autocapitalize_and_autocorrect_inheriting() const { return has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_AUTOCAPITALIZE_AND_AUTOCORRECT_INHERITING); }

    // https://html.spec.whatwg.org/multipage/forms.html#category-label
    bool is_labelable() const
    {
        if (has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_LABELABLE))
            return true;
        if (has_class_category(DOM::RustFFI::HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE))
            return input_element_is_labelable();
        return is_form_associated_custom_element();
    }

    GC::Ptr<DOM::NodeList> labels();

    // Has the painted output of this form-associated element follow its disabled state, which may have changed.
    void disabled_state_may_have_changed();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
    // NB: libweb_rust works out the value of the elements of a class whose C++ class does not override these, see
    //     form_value in Rust/src/dom/element_steps.rs.
    virtual Utf16String form_value() const { return optional_value_from_rust().value_or({}); }
    virtual Optional<Utf16String> optional_value() const { return optional_value_from_rust(); }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset-control
    // NB: libweb_rust invokes the reset algorithm of an element, and calls this only for an element whose class
    //     overrides it, see Rust/src/html/form_controls.rs.
    virtual void reset_algorithm() { VERIFY_NOT_REACHED(); }

    virtual void clear_algorithm();

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#mutability
    virtual bool is_mutable() const { return true; }

    virtual Optional<ARIA::Role> default_role() const override;
    virtual Optional<Utf16String> default_aria_state_or_property_value(Utf16FlyString const&) const override;
    Optional<GC::RootVector<GC::Ref<DOM::Element>>> default_aria_state_or_property_elements(Utf16FlyString const&) const;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    OrderedHashMap<Utf16FlyString, Utf16String>& internal_content_attribute_map();
    Optional<Utf16String> internal_content_attribute(Utf16FlyString const&) const;

    WebIDL::ExceptionOr<GC::Ref<ElementInternals>> attach_internals();

    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;

    enum class PopoverVisibilityState : u8 {
        Hidden,
        Showing,
    };
    // NB: libweb_rust writes the popover visibility state, see Rust/src/html/popover.rs.
    PopoverVisibilityState popover_visibility_state() const { return (m_html_element_state & DOM::RustFFI::HTML_ELEMENT_STATE_POPOVER_SHOWING) ? PopoverVisibilityState::Showing : PopoverVisibilityState::Hidden; }

    bool is_inert() const { return has_element_core_flag(DOM::RustFFI::ELEMENT_IS_INERT); }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
    // NB: libweb_rust works this out, see Rust/src/html/html_element.rs.
    bool draggable() const;

    // An autonomous custom element is called a form-associated custom element if the element is associated with a
    // custom element definition whose form-associated field is set to true.
    bool is_form_associated_custom_element() const { return has_element_core_flag(DOM::RustFFI::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM); }

    // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
    // https://html.spec.whatwg.org/multipage/rendering.html#the-button-element-2:button-layout-2
    virtual bool uses_button_layout() const { return is_html_button_element(); }

    // https://drafts.csswg.org/css-ui/#devolvable
    bool is_devolvable_widget() const
    {
        if (has_class_category(DOM::RustFFI::HTML_ELEMENT_IS_DEVOLVABLE_WIDGET))
            return true;
        return has_class_category(DOM::RustFFI::HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE) && input_element_is_devolvable_widget();
    }

    // https://html.spec.whatwg.org/multipage/sections.html#get-an-element's-computed-heading-level
    // NB: libweb_rust works this out, see Rust/src/html/html_element.rs.
    WebIDL::UnsignedLong computed_heading_level() const;

    static void rust_rendered_text_box(void const* read, DOM::Node*, DOM::RustFFI::RenderedTextBox*);
    static u8 rust_aria_step(DOM::Node*, DOM::RustFFI::AriaStep);
    static bool rust_offset_parent_step(void const* read, DOM::Node*, DOM::RustFFI::OffsetParentStep);

    // The event target whose event handler of the name the event handler IDL attributes of HTML::GlobalEventHandlers
    // get and set on the element.
    GC::Ptr<DOM::EventTarget> global_event_handlers_to_event_target(Utf16FlyString const& event_name);

    static void update_inertness_after_modal_blocking_change(HTMLElement& dialog);
    static HTMLElement const* blocking_modal_dialog(DOM::Document const&);
    static void update_inertness_after_assigned_slot_change(DOM::Node& slottable, DOM::Node* old_slot, DOM::Node* new_slot);

protected:
    explicit HTMLElement(DOM::VtableProbe);
    explicit HTMLElement(DOM::RustMadePrefix);
    virtual ~HTMLElement() override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual WebIDL::ExceptionOr<void> cloned(DOM::Node&, bool) const override;
    virtual void inserted() override;

    void set_inert(bool inert) { set_element_core_flag(DOM::RustFFI::ELEMENT_IS_INERT, inert); }
    static void update_inertness(DOM::Node& root, HTMLElement const* blocking_modal_dialog);
    static void update_inertness_where_stale(DOM::Node&, HTMLElement const* blocking_modal_dialog);

    [[nodiscard]] Utf16String get_the_text_steps();

    static void set_own_inline_style(DOM::Element&, CSS::CSSStyleProperties const& defaults);

    virtual void computed_properties_changed() override;
    virtual bool needs_preparation_for_style_computation() const override;
    virtual void prepare_for_style_computation() override;

private:
    GC::Ptr<DOM::Element> offset_parent_in_up_to_date_layout(Layout::BegunRead const&) const;

    // Gives the slider track of a progress or meter element the style of the element's appearance.
    void update_slider_track_style(DOM::Element& slider_track) const;

    friend struct DOM::RustElementObjectHooks;

    bool has_class_category(u8 category) const { return ladybird_html_element_categories.data()[to_underlying(node_class_id())] & category; }
    bool input_element_is_labelable() const;
    bool input_element_is_devolvable_widget() const;

    struct RareData;
    virtual OwnPtr<DOM::Node::RareData> create_rare_data() const override;
    RareData& ensure_html_element_rare_data() const;
    RareData* html_element_rare_data();
    RareData const* html_element_rare_data() const;

    friend class FormAssociatedElement;
    FormAssociatedElement::RareData* form_associated_rare_data();
    FormAssociatedElement::RareData const* form_associated_rare_data() const;
    FormAssociatedElement::RareData& ensure_form_associated_rare_data();

    virtual void did_receive_focus() override;
    virtual void did_lose_focus() override;
};

// https://html.spec.whatwg.org/multipage/scripting.html#template-contents, which libweb_rust keeps, see
// Rust/src/html/template.rs.
WEB_API GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const&);

}
