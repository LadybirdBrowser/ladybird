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
#include <LibWeb/HTML/ToggleTaskTracker.h>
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

using ShowPopoverOptions = Bindings::ShowPopoverOptions;
using TogglePopoverOptions = Bindings::TogglePopoverOptions;

using TogglePopoverOptionsOrForceBoolean = Variant<TogglePopoverOptions, bool>;

enum class ThrowExceptions {
    Yes,
    No,
};

enum class FocusPreviousElement {
    Yes,
    No,
};

enum class FireEvents {
    Yes,
    No,
};

enum class ExpectedToBeShowing {
    Yes,
    No,
};

enum class IgnoreDomState {
    Yes,
    No,
};

enum class IsPopover {
    Yes,
    No,
};

// NB: libweb_rust defines, allocates and destroys every element whose class is HTMLElement, see
//     Rust/src/dom/element_objects.rs. Its subclasses with members of their own C++ allocates.
class WEB_API HTMLElement
    : public DOM::Element
    , public HTML::GlobalEventHandlers
    , public HTML::HTMLOrSVGOrMathMLElement<HTMLElement>
    , public FormAssociatedElement {
    WEB_WRAPPABLE(HTMLElement, DOM::Element);

public:
    Optional<Utf16String> title() const { return attribute(HTML::AttributeNames::title); }

    bool translate() const;
    void set_translate(bool);

    Utf16FlyString dir() const;
    void set_dir(Utf16View);

    virtual bool is_focusable() const override;
    bool is_content_editable() const;
    Utf16FlyString content_editable() const;
    ContentEditableState content_editable_state() const { return m_content_editable_state; }
    WebIDL::ExceptionOr<void> set_content_editable(Utf16FlyString const&);

    Utf16String inner_text();
    void set_inner_text(Utf16View const&);

    [[nodiscard]] Utf16String outer_text();
    WebIDL::ExceptionOr<void> set_outer_text(Utf16View const&);

    int offset_top() const;
    int offset_left() const;
    int offset_width() const;
    int offset_height() const;
    GC::Ptr<Element> offset_parent() const;
    GC::Ptr<Element> scroll_parent() const;

    Variant<bool, double, Utf16String, Empty> hidden() const;
    void set_hidden(Variant<bool, double, Utf16String, Empty> const&);

    void click();

    [[nodiscard]] Utf16String access_key_label() const;

    bool spellcheck() const;
    void set_spellcheck(bool);

    Utf16FlyString writing_suggestions() const;
    void set_writing_suggestions(Utf16View);

    enum class AutocapitalizationHint {
        Default,
        None,
        Sentences,
        Words,
        Characters
    };

    AutocapitalizationHint own_autocapitalization_hint() const;
    Utf16FlyString autocapitalize() const;
    void set_autocapitalize(Utf16View);

    enum class AutocorrectionState {
        On,
        Off
    };

    AutocorrectionState used_autocorrection_state() const;
    bool autocorrect() const;
    void set_autocorrect(bool);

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

    virtual Optional<ARIA::Role> default_role() const override;
    virtual Optional<Utf16String> default_aria_state_or_property_value(Utf16FlyString const&) const override;
    Optional<GC::RootVector<GC::Ref<DOM::Element>>> default_aria_state_or_property_elements(Utf16FlyString const&) const;

    // https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    OrderedHashMap<Utf16FlyString, Utf16String>& internal_content_attribute_map();
    Optional<Utf16String> internal_content_attribute(Utf16FlyString const&) const;

    WebIDL::ExceptionOr<GC::Ref<ElementInternals>> attach_internals();

    void set_popover(Optional<Utf16String> value);
    Optional<Utf16FlyString> popover() const;
    Optional<Utf16FlyString> opened_in_popover_mode() const;

    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;

    enum class PopoverVisibilityState : u8 {
        Hidden,
        Showing,
    };
    PopoverVisibilityState popover_visibility_state() const { return m_popover_visibility_state; }
    void set_popover_visibility_state(PopoverVisibilityState);

    WebIDL::ExceptionOr<void> show_popover(ShowPopoverOptions const& = {});
    WebIDL::ExceptionOr<void> hide_popover_for_bindings();
    WebIDL::ExceptionOr<bool> toggle_popover(TogglePopoverOptionsOrForceBoolean const&);

    WebIDL::ExceptionOr<bool> check_popover_validity(ExpectedToBeShowing expected_to_be_showing, ThrowExceptions throw_exceptions, GC::Ptr<DOM::Document>, IgnoreDomState ignore_dom_state);
    WebIDL::ExceptionOr<void> show_popover(ThrowExceptions throw_exceptions, GC::Ptr<HTMLElement> source);
    WebIDL::ExceptionOr<void> hide_popover(FocusPreviousElement focus_previous_element, FireEvents fire_events, ThrowExceptions throw_exceptions, IgnoreDomState ignore_dom_state, GC::Ptr<HTMLElement> source);

    static void hide_all_popovers_until(Variant<GC::Ptr<HTMLElement>, GC::Ptr<DOM::Document>> endpoint, FocusPreviousElement focus_previous_element, FireEvents fire_events);
    static GC::Ptr<HTMLElement> topmost_popover_ancestor(GC::Ptr<DOM::Node> new_popover_or_top_layer_element, Vector<GC::Ref<HTMLElement>> const& popover_list, GC::Ptr<HTMLElement> source, IsPopover is_popover);

    static void light_dismiss_open_popovers(UIEvents::PointerEvent const&, GC::Ptr<DOM::Node>);

    bool is_inert() const { return has_element_core_flag(DOM::RustFFI::ELEMENT_IS_INERT); }

    bool draggable() const;
    void set_draggable(bool draggable);

    virtual bool is_valid_command(Utf16View) { return false; }
    virtual void command_steps(DOM::Element&, Utf16View) { }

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

    WebIDL::UnsignedLong computed_heading_level() const;
    WebIDL::UnsignedLong computed_heading_offset() const;

protected:
    explicit HTMLElement(DOM::VtableProbe);
    explicit HTMLElement(DOM::RustMadePrefix);
    virtual ~HTMLElement() override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual WebIDL::ExceptionOr<void> cloned(DOM::Node&, bool) const override;
    virtual void inserted() override;

    void set_inert(bool inert) { set_element_core_flag(DOM::RustFFI::ELEMENT_IS_INERT, inert); }
    void set_subtree_inertness(bool is_inert);

    [[nodiscard]] Utf16String get_the_text_steps();

    static void set_own_inline_style(DOM::Element&, CSS::CSSStyleProperties const& defaults);

    virtual void computed_properties_changed() override;

private:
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

    virtual FormAssociatedElement::RareData* form_associated_rare_data() override;
    virtual FormAssociatedElement::RareData const* form_associated_rare_data() const override;
    virtual FormAssociatedElement::RareData& ensure_form_associated_rare_data() override;

    // ^FormAssociatedElement
    virtual HTMLElement& form_associated_element_to_html_element() override { return *this; }

    // ^HTML::GlobalEventHandlers
    virtual GC::Ptr<DOM::EventTarget> global_event_handlers_to_event_target(Utf16FlyString const& event_name) override;
    virtual void did_receive_focus() override;
    virtual void did_lose_focus() override;

    GC::Ref<DOM::DocumentFragment> rendered_text_fragment(Utf16View const& input);

    void queue_a_popover_toggle_event_task(Utf16FlyString old_state, Utf16FlyString new_state, GC::Ptr<HTMLElement> source);

    static Optional<Utf16FlyString> popover_value_to_state(Optional<Utf16View> value);
    void hide_popover_stack_until(Vector<GC::Ref<HTMLElement>> const& popover_list, FocusPreviousElement focus_previous_element, FireEvents fire_events);
    GC::Ptr<HTMLElement> nearest_inclusive_open_popover();
    GC::Ptr<HTMLElement> nearest_inclusive_target_popover();
    static void close_entire_popover_list(Vector<GC::Ref<HTMLElement>> const& popover_list, FocusPreviousElement focus_previous_element, FireEvents fire_events);
    static GC::Ptr<HTMLElement> topmost_clicked_popover(GC::Ptr<DOM::Node> node);
    size_t popover_stack_position();

    // https://html.spec.whatwg.org/multipage/interaction.html#attr-contenteditable
    ContentEditableState m_content_editable_state { ContentEditableState::Inherit };

    // https://html.spec.whatwg.org/multipage/interaction.html#click-in-progress-flag
    bool m_click_in_progress { false };

    // Popover API

    // https://html.spec.whatwg.org/multipage/popover.html#popover-visibility-state
    PopoverVisibilityState m_popover_visibility_state { PopoverVisibilityState::Hidden };

    // https://html.spec.whatwg.org/multipage/popover.html#popover-showing-or-hiding
    bool m_popover_showing_or_hiding { false };
};

// https://html.spec.whatwg.org/multipage/scripting.html#template-contents, which libweb_rust keeps, see
// Rust/src/html/template.rs.
WEB_API GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const&);

}
