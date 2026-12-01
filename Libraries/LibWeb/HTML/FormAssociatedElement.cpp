/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Utf16StringBuilder.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/Bindings/CSS.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Invalidation/LanguageInvalidator.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EditingHostManager.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/SelectionchangeEventDispatching.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/DOM/SubtreeInsertionScope.h>
#include <LibWeb/Editing/EditCommand.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/SpellCheckController.h>
#include <LibWeb/Editing/WritingSuggestionController.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactionNames.h>
#include <LibWeb/HTML/Focus.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLDataListElement.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLegendElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/ValidityState.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Selection/CaretNavigation.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

FormAssociatedElement::FACERareData& FormAssociatedElement::ensure_face_rare_data()
{
    auto& face_rare_data = ensure_form_associated_rare_data().face_rare_data;
    if (!face_rare_data)
        face_rare_data = make<FACERareData>();
    return *face_rare_data;
}

FormAssociatedElement::FACERareData const& FormAssociatedElement::face_rare_data() const
{
    static NeverDestroyed<FACERareData> empty_data;
    auto const* rare_data = form_associated_rare_data();
    return rare_data && rare_data->face_rare_data ? *rare_data->face_rare_data : *empty_data;
}

HTMLFormElement* FormAssociatedElement::form()
{
    auto* rare_data = form_associated_rare_data();
    return rare_data ? rare_data->form.ptr().ptr() : nullptr;
}

HTMLFormElement const* FormAssociatedElement::form() const
{
    auto const* rare_data = form_associated_rare_data();
    return rare_data ? rare_data->form.ptr().ptr() : nullptr;
}

void FormAssociatedElement::set_custom_validity_error_message(Badge<ElementInternals>, Utf16View value)
{
    if (value.is_empty()) {
        if (auto* rare_data = form_associated_rare_data())
            rare_data->custom_validity_error_message = {};
        return;
    }
    ensure_form_associated_rare_data().custom_validity_error_message = Utf16String::from_utf16(value);
}

ValidityStateFlags const& FormAssociatedElement::face_validity_flags() const
{
    return face_rare_data().validity_flags;
}

Utf16String const& FormAssociatedElement::face_validation_message() const
{
    return face_rare_data().validation_message;
}

FormAssociatedElement::FACESubmissionValue const& FormAssociatedElement::face_submission_value() const
{
    return face_rare_data().submission_value;
}

static SelectionDirection string_to_selection_direction(Utf16View value)
{
    if (value == u"forward"sv)
        return SelectionDirection::Forward;
    if (value == u"backward"sv)
        return SelectionDirection::Backward;
    return SelectionDirection::None;
}

static SelectionDirection string_to_selection_direction(Optional<Utf16View> value)
{
    if (!value.has_value())
        return SelectionDirection::None;
    return string_to_selection_direction(*value);
}

static Optional<Utf16View> optional_utf16_view(Optional<Utf16String> const& string)
{
    if (!string.has_value())
        return {};
    return string->utf16_view();
}

static WebIDL::ExceptionOr<void> validate_selection_direction_applies(FormAssociatedTextControlElement& text_control)
{
    auto const& html_element = text_control.text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto const& input_element = static_cast<HTMLInputElement const&>(html_element);
        if (!input_element.selection_direction_applies())
            return WebIDL::InvalidStateError::create(HTML::relevant_realm(input_element), "selectionDirection does not apply to element"_utf16);
    }
    return {};
}

// https://html.spec.whatwg.org/multipage/forms.html#form-associated-element
bool FormAssociatedElement::is_form_associated_element() const
{
    return form_associated_element_to_html_element().is_form_associated_custom_element();
}

// https://html.spec.whatwg.org/multipage/forms.html#category-listed
bool FormAssociatedElement::is_listed() const
{
    return form_associated_element_to_html_element().is_form_associated_custom_element();
}

// https://html.spec.whatwg.org/multipage/forms.html#category-submit
bool FormAssociatedElement::is_submittable() const
{
    return form_associated_element_to_html_element().is_form_associated_custom_element();
}

// https://html.spec.whatwg.org/multipage/forms.html#category-reset
bool FormAssociatedElement::is_resettable() const
{
    return form_associated_element_to_html_element().is_form_associated_custom_element();
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#custom-elements-core-concepts%3Aconcept-form-reset-control
void FormAssociatedElement::reset_algorithm()
{
    // The reset algorithm for form-associated custom elements is to enqueue a custom element callback reaction with
    // the element, callback name "formResetCallback", and « ».
    auto& html_element = form_associated_element_to_html_element();
    if (!html_element.is_form_associated_custom_element())
        return;

    html_element.enqueue_a_custom_element_callback_reaction(CustomElementReactionNames::formResetCallback);
}

void FormAssociatedElement::set_form(HTMLFormElement* form)
{
    auto& element = form_associated_element_to_html_element();
    GC::Ptr<HTMLFormElement> old_form { this->form() };
    if (old_form)
        old_form->remove_associated_element({}, element);
    if (form)
        ensure_form_associated_rare_data().form = form;
    else if (auto* rare_data = form_associated_rare_data())
        rare_data->form = nullptr;

    auto in_associated_elements_list = form && &element.root() == &form->root();
    if (in_associated_elements_list)
        form->add_associated_element({}, element);
    if (auto* rare_data = form_associated_rare_data())
        rare_data->in_associated_elements_list = in_associated_elements_list;
    if (old_form.ptr() != form) {
        element.document().bump_form_controls_version();
        form_associated_element_form_owner_changed();
    }
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validity
GC::Ref<ValidityState const> FormAssociatedElement::validity() const
{
    return ValidityState::create(*this);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-setcustomvalidity
void FormAssociatedElement::set_custom_validity(Utf16String error)
{
    // The setCustomValidity(error) method steps are:

    // 1. Set error to the result of normalizing newlines given error.
    error = Infra::normalize_newlines(error);

    // 2. Set the custom validity error message to error.
    if (error.is_empty()) {
        if (auto* rare_data = form_associated_rare_data())
            rare_data->custom_validity_error_message = {};
    } else {
        ensure_form_associated_rare_data().custom_validity_error_message = error;
    }

    // AD-HOC: Setting a custom validity error changes which validity pseudo-classes match.
    CSS::Invalidation::invalidate_style_after_validity_change(form_associated_element_to_html_element());
}

bool FormAssociatedElement::enabled() const
{
    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
    auto const& html_element = form_associated_element_to_html_element();

    // A form control is disabled if any of the following are true:
    // - The element is a button, input, select, textarea, or form-associated custom element, and the disabled attribute is specified on this element (regardless of its value); or
    if ((is<HTMLButtonElement>(html_element) || is<HTMLInputElement>(html_element) || is<HTMLSelectElement>(html_element) || is<HTMLTextAreaElement>(html_element) || form_associated_element_to_html_element().is_form_associated_custom_element()) && html_element.has_attribute(HTML::AttributeNames::disabled))
        return false;

    // - The element is a descendant of a fieldset element whose disabled attribute is specified, and is not a descendant of that fieldset element's first legend element child, if any.
    for (auto* fieldset_ancestor = html_element.first_ancestor_of_type<HTMLFieldSetElement>(); fieldset_ancestor; fieldset_ancestor = fieldset_ancestor->first_ancestor_of_type<HTMLFieldSetElement>()) {
        if (fieldset_ancestor->has_attribute(HTML::AttributeNames::disabled)) {
            auto* first_legend_element_child = fieldset_ancestor->first_child_of_type<HTMLLegendElement>();
            if (!first_legend_element_child || !html_element.is_descendant_of(*first_legend_element_child))
                return false;
        }
    }

    return true;
}

void FormAssociatedElement::set_parser_inserted(Badge<HTMLParser>)
{
    ensure_form_associated_rare_data().parser_inserted = true;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:nodes-are-inserted
void FormAssociatedElement::form_node_was_inserted()
{
    // 1. If the form-associated element's parser inserted flag is set, then return.
    auto* rare_data = form_associated_rare_data();
    if (rare_data && rare_data->parser_inserted) {
        if (auto* form = this->form()) {
            if (!rare_data->in_associated_elements_list) {
                form->add_associated_element({}, form_associated_element_to_html_element());
                rare_data->in_associated_elements_list = true;
            }
            if (is_submit_button())
                form->default_button_state_maybe_changed();
        }
        return;
    }

    // 2. Reset the form owner of the form-associated element.
    reset_form_owner();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:nodes-are-removed
void FormAssociatedElement::form_node_was_removed()
{
    // 1. If the form-associated element has a form owner and the form-associated element and its form owner are no longer in the same tree, then reset the form owner of the form-associated element.
    auto* form = this->form();
    if (form && &form_associated_element_to_html_element().root() != &form->root())
        reset_form_owner();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:attr-fae-form-2
void FormAssociatedElement::form_node_was_moved()
{
    // When a listed form-associated element's form attribute is set, changed, or removed, then the user agent must reset the form owner of that element.
    auto* form = this->form();
    if (form && &form_associated_element_to_html_element().root() != &form->root())
        reset_form_owner();
    else if (form && is_submit_button())
        form->default_button_state_maybe_changed();
}

void FormAssociatedElement::reposition_associated_elements_after_move(Badge<DOM::Element>, DOM::Node& moved_subtree_root)
{
    GC::RootHashMap<GC::Ref<HTMLFormElement>, GC::RootVector<GC::Ref<HTMLElement>>> moved_elements_by_form;
    moved_subtree_root.for_each_in_inclusive_subtree_of_type<HTMLElement>([&](HTMLElement& element) {
        if (!element.is_form_associated_element())
            return TraversalDecision::Continue;

        FormAssociatedElement& form_associated_element = element;
        auto const* rare_data = form_associated_element.form_associated_rare_data();
        if (!rare_data || !rare_data->in_associated_elements_list)
            return TraversalDecision::Continue;

        if (auto* form = form_associated_element.form())
            moved_elements_by_form.ensure(*form).append(element);
        return TraversalDecision::Continue;
    });

    for (auto& [form, moved_elements] : moved_elements_by_form)
        form->reposition_moved_associated_elements({}, moved_elements);
}

void FormAssociatedElement::submit_button_state_changed()
{
    auto const* rare_data = form_associated_rare_data();
    if (!rare_data || !rare_data->in_associated_elements_list)
        return;

    if (auto* form = this->form())
        form->associated_element_submit_button_state_changed({}, form_associated_element_to_html_element());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-3
void FormAssociatedElement::form_node_attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& value)
{
    // When a listed form-associated element's form attribute is set, changed, or removed, then the user agent must
    // reset the form owner of that element.
    if (name == HTML::AttributeNames::form) {
        auto& html_element = form_associated_element_to_html_element();

        if (value.has_value())
            html_element.document().add_form_associated_element_with_form_attribute(*this);
        else
            html_element.document().remove_form_associated_element_with_form_attribute(*this);

        reset_form_owner();
    }
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-4
void FormAssociatedElement::element_id_changed(Badge<DOM::Document>)
{
    // When a listed form-associated element has a form attribute and the ID of any of the elements in the tree changes,
    // then the user agent must reset the form owner of that form-associated element.
    VERIFY(form_associated_element_to_html_element().has_attribute(HTML::AttributeNames::form));
    reset_form_owner();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms:category-listed-5
void FormAssociatedElement::element_with_id_was_added_or_removed(Badge<DOM::Document>)
{
    // When a listed form-associated element has a form attribute and an element with an ID is inserted into or removed
    // from the Document, then the user agent must reset the form owner of that form-associated element.
    VERIFY(form_associated_element_to_html_element().has_attribute(HTML::AttributeNames::form));
    reset_form_owner();
}

static HTMLFormElement* nearest_form_ancestor(HTMLElement& element)
{
    auto* subtree_insertion_scope = element.document().subtree_insertion_scope();
    for (auto* ancestor = element.parent(); ancestor; ancestor = ancestor->parent()) {
        if (subtree_insertion_scope && ancestor == &subtree_insertion_scope->parent())
            return subtree_insertion_scope->nearest_inclusive_form_ancestor_of_parent().ptr();
        if (auto* form = as_if<HTMLFormElement>(*ancestor))
            return form;
    }
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#reset-the-form-owner
void FormAssociatedElement::reset_form_owner()
{
    auto& html_element = form_associated_element_to_html_element();
    GC::Ptr<HTMLFormElement> old_form { form() };

    // 1. Unset element's parser inserted flag.
    if (auto* rare_data = form_associated_rare_data())
        rare_data->parser_inserted = false;

    // 2. If all of the following conditions are true
    //    - element's form owner is not null
    //    - element is not listed or its form content attribute is not present
    //    - element's form owner is its nearest form element ancestor after the change to the ancestor chain
    //    then do nothing, and return.
    if (auto* form = this->form(); form
        && (!is_listed() || !html_element.has_attribute(HTML::AttributeNames::form))
        && nearest_form_ancestor(html_element) == form) {
        if (is_submit_button())
            form->default_button_state_maybe_changed();
        return;
    }

    // AD-HOC: The spec states:
    //         - When the user agent resets the form owner of a form-associated custom element and doing so changes the
    //           form owner, its formAssociatedCallback is called, given the new form owner (or null if no owner) as an
    //           argument.
    //         However, this is not specified as algorithmic steps, so we have to do this ourselves.
    //         Spec issue: https://github.com/whatwg/html/issues/12169
    // 3. Set element's form owner to null.
    // OPTIMIZATION: An element with no form owner has nothing to unset.
    if (old_form)
        set_form(nullptr);

    // 4. If element is listed, has a form content attribute, and is connected, then:
    // OPTIMIZATION: The subtree attribute name filter rules out the attribute for most elements without a lookup.
    auto might_have_form_attribute = (html_element.subtree_name_filter() & DOM::Element::name_filter_bit(HTML::AttributeNames::form)) != 0;
    if (might_have_form_attribute && is_listed() && html_element.is_connected() && html_element.has_attribute(HTML::AttributeNames::form)) {
        // 1. If the first element in element's tree, in tree order, to have an ID that is identical to element's form content attribute's value, is a form element, then associate the element with that form element.
        auto form_value = html_element.attribute(HTML::AttributeNames::form);
        html_element.root().for_each_in_inclusive_subtree_of_type<HTMLElement>([this, &form_value](auto& element) {
            if (element.id() == form_value) {
                if (is<HTMLFormElement>(element))
                    set_form(as<HTMLFormElement>(&element));
                return TraversalDecision::Break;
            }

            return TraversalDecision::Continue;
        });
    }

    // 5. Otherwise, if element has an ancestor form element, then associate element with the nearest such ancestor form element.
    else {
        if (auto* form_ancestor = nearest_form_ancestor(html_element))
            set_form(form_ancestor);
    }

    // See the AD-HOC comment above.
    auto* new_form = form();
    if (new_form != old_form.ptr() && html_element.is_form_associated_custom_element())
        html_element.enqueue_a_form_associated_callback_reaction(new_form);

    if ((old_form || new_form) && is_submit_button()) {
        if (old_form)
            old_form->default_button_state_maybe_changed();
        if (new_form && new_form != old_form.ptr())
            new_form->default_button_state_maybe_changed();
    }
}

void FormAssociatedElement::form_associated_element_was_inserted()
{
    update_face_disabled_state();
}

void FormAssociatedElement::form_associated_element_was_removed(DOM::Node*)
{
    update_face_disabled_state();
}

void FormAssociatedElement::form_associated_element_was_moved(GC::Ptr<DOM::Node>)
{
    update_face_disabled_state();
}

void FormAssociatedElement::form_associated_element_form_owner_changed()
{
}

void FormAssociatedElement::form_associated_element_attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const&, Optional<Utf16String> const&, Optional<Utf16FlyString> const&)
{
    if (name == HTML::AttributeNames::disabled)
        update_face_disabled_state();
}

// AD-HOC: The specification states that when the disabled state of a form-associated custom element is changed,
//         its formDisabledCallback should be enqueued. However, there are no explicit algorithmic steps for this
//         outside of "upgrade an element". We track the disabled state and enqueue the callback when it changes.
//         See: https://github.com/whatwg/html/issues/12169
void FormAssociatedElement::update_face_disabled_state()
{
    auto& html_element = form_associated_element_to_html_element();
    if (!html_element.is_form_associated_custom_element())
        return;

    bool is_disabled = !enabled();
    if (is_disabled == face_rare_data().disabled_state)
        return;

    ensure_face_rare_data().disabled_state = is_disabled;

    html_element.enqueue_a_form_disabled_callback_reaction(is_disabled);
}

// https://w3c.github.io/webdriver/#dfn-clear-algorithm
void FormAssociatedElement::clear_algorithm()
{
    // When the clear algorithm is invoked for an element that does not define its own clear algorithm, its reset
    // algorithm must be invoked instead.
    reset_algorithm();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
Utf16String FormAssociatedElement::form_action() const
{
    // The formAction IDL attribute must reflect the formaction content attribute, except that on getting, when the content attribute is missing or its value is the empty string,
    // the element's node document's URL must be returned instead.
    auto& html_element = form_associated_element_to_html_element();
    auto form_action_attribute = html_element.attribute(HTML::AttributeNames::formaction);
    if (!form_action_attribute.has_value() || form_action_attribute.value().is_empty()) {
        return html_element.document().url_string_for_bindings();
    }

    if (auto maybe_url = html_element.document().encoding_parse_url(form_action_attribute.value()); maybe_url.has_value())
        return utf16_string_from_url_ascii(maybe_url->to_string());
    return {};
}

void FormAssociatedElement::set_form_action(Utf16View value)
{
    auto& html_element = form_associated_element_to_html_element();
    html_element.set_attribute_value(HTML::AttributeNames::formaction, value);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-reportvalidity
bool FormAssociatedElement::report_validity()
{
    // The reportValidity() method, when invoked, must run the report validity steps on this element.
    return report_validity_steps();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-checkvalidity
bool FormAssociatedElement::check_validity()
{
    // The checkValidity() method, when invoked, must run the check validity steps on this element.
    return check_validity_steps();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-willvalidate
bool FormAssociatedElement::will_validate() const
{
    // The willValidate attribute's getter must return true, if this element is a candidate for constraint validation,
    // and false otherwise (i.e., false if any conditions are barring it from constraint validation).
    return is_candidate_for_constraint_validation();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validationmessage
Utf16String FormAssociatedElement::validation_message() const
{
    // 1. If this element is not a candidate for constraint validation or if this element satisfies its constraints,
    //    then return the empty string.
    if (!is_candidate_for_constraint_validation() || satisfies_its_constraints())
        return {};

    // 2. Return a suitably localized message that the user agent would show the user if this were the only form
    //    control with a validity constraint problem. If the user agent would not actually show a textual message in
    //    such a situation (e.g., it would show a graphical cue instead), then return a suitably localized message that
    //    expresses (one or more of) the validity constraint(s) that the control does not satisfy.

    // If the element is a candidate for constraint validation and is suffering from a custom error, then
    // the custom validity error message should be present in the return value.
    if (suffering_from_a_custom_error()) {
        auto const* rare_data = form_associated_rare_data();
        VERIFY(rare_data);
        return rare_data->custom_validity_error_message;
    }

    if (suffering_from_being_missing())
        return "Complete this required field."_utf16;

    // FIXME: Return more specific localized messages
    return "Invalid form"_utf16;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#check-validity-steps
bool FormAssociatedElement::check_validity_steps()
{
    // 1. If element is a candidate for constraint validation and does not satisfy its constraints
    if (is_candidate_for_constraint_validation() && !satisfies_its_constraints()) {
        auto& element = form_associated_element_to_html_element();
        // 1. Fire an event named invalid at element, with the cancelable attribute initialized to true
        element.dispatch_event(DOM::Event::create(
            EventNames::invalid,
            { .cancelable = true },
            HighResolutionTime::current_high_resolution_time(relevant_global_object(element))));
        // 2. Return false.
        return false;
    }
    return true;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#report-validity-steps
bool FormAssociatedElement::report_validity_steps()
{
    // 1. If element is a candidate for constraint validation and does not satisfy its constraints, then:
    if (is_candidate_for_constraint_validation() && !satisfies_its_constraints()) {
        auto& element = form_associated_element_to_html_element();
        // 1. Let report be the result of firing an event named invalid at element, with the cancelable attribute initialized to true.
        auto report = element.dispatch_event(DOM::Event::create(
            EventNames::invalid,
            { .cancelable = true },
            HighResolutionTime::current_high_resolution_time(relevant_global_object(element))));

        // 2. If report is true, then report the problems with the constraints of this element to the user. When reporting the problem with the constraints to the user,
        //    the user agent may run the focusing steps for element, and may change the scrolling position of the document, or perform some other action that brings
        //    element to the user's attention. User agents may report more than one constraint violation, if element suffers from multiple problems at once.
        if (report)
            show_validation_message();

        // 3. Return false.
        return false;
    }

    // 2. Return true.
    return true;
}

bool FormAssociatedElement::show_validation_message()
{
    auto& element = form_associated_element_to_html_element();
    auto validation_anchor = face_rare_data().validation_anchor.ptr();
    auto& anchor = validation_anchor ? *validation_anchor : element;
    if (!anchor.check_visibility({}))
        return false;
    run_focusing_steps(&anchor);
    // A focus handler can hide the anchor. Keep the focus decision, and omit the prompt for the hidden field.
    if (!anchor.check_visibility({}))
        return true;
    DOM::Element::ScrollIntoViewOptions options;
    options.block = DOM::Element::ScrollLogicalPosition::Nearest;
    options.inline_ = DOM::Element::ScrollLogicalPosition::Nearest;
    options.behavior = DOM::Element::ScrollBehavior::Instant;
    anchor.scroll_into_view(options, nullptr);

    auto& document = anchor.document();
    auto navigable = document.navigable();
    if (!navigable || !document.is_fully_active() || !anchor.is_connected())
        return false;
    auto message = element.is_form_associated_custom_element() ? face_validation_message() : validation_message();
    if (message.is_empty())
        return false;
    auto rect = anchor.get_bounding_client_rect();
    auto position = navigable->to_page_position(CSSPixelPoint { rect.left(), rect.bottom() });
    document.page().client().page_did_show_validation_message(navigable->local_root()->id(), position, move(message));
    return true;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#candidate-for-constraint-validation
bool FormAssociatedElement::is_candidate_for_constraint_validation() const
{
    // A submittable element is a candidate for constraint validation except when a condition has barred the element from constraint validation.
    if (!is_submittable())
        return false;

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#enabling-and-disabling-form-controls%3A-the-disabled-attribute%3Abarred-from-constraint-validation
    // If an element is disabled, it is barred from constraint validation.
    if (!enabled())
        return false;

    auto const& html_element = form_associated_element_to_html_element();

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-datalist-element%3Abarred-from-constraint-validation
    // If an element has a datalist element ancestor, it is barred from constraint validation.
    if (html_element.first_ancestor_of_type<HTMLDataListElement>())
        return false;

    if (is<HTMLInputElement>(html_element)) {
        auto const& input_element = as<HTMLInputElement>(html_element);

        // https://html.spec.whatwg.org/multipage/input.html#hidden-state-(type%3Dhidden)%3Abarred-from-constraint-validation
        // If an input element's type attribute is in the Hidden state, it is barred from constraint validation.
        if (input_element.type_state() == HTMLInputElement::TypeAttributeState::Hidden)
            return false;

        // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type%3Dreset)%3Abarred-from-constraint-validation
        // When an input element's type attribute is in the Reset Button state, the rules in this section apply.
        // The element is barred from constraint validation.
        if (input_element.type_state() == HTMLInputElement::TypeAttributeState::ResetButton)
            return false;

        // https://html.spec.whatwg.org/multipage/input.html#button-state-(type%3Dbutton)%3Abarred-from-constraint-validation
        // When an input element's type attribute is in the Button state, the rules in this section apply.
        // The element is barred from constraint validation.
        if (input_element.type_state() == HTMLInputElement::TypeAttributeState::Button)
            return false;

        // https://html.spec.whatwg.org/multipage/input.html#the-readonly-attribute%3Abarred-from-constraint-validation
        // If the readonly attribute is specified on an input element, the element is barred from constraint validation.
        if (input_element.has_attribute(HTML::AttributeNames::readonly))
            return false;
    }

    if (is<HTMLButtonElement>(html_element)) {
        auto const& button_element = as<HTMLButtonElement>(html_element);

        // https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element%3Abarred-from-constraint-validation
        // If the element is not a submit button, the element is barred from constraint validation.
        if (!button_element.is_submit_button())
            return false;
    }

    if (is<HTMLTextAreaElement>(html_element)) {
        // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element%3Abarred-from-constraint-validation
        // If the readonly attribute is specified on a textarea element, the element is barred from constraint validation.
        if (html_element.has_attribute(HTML::AttributeNames::readonly))
            return false;
    }

    // https://html.spec.whatwg.org/multipage/custom-elements.html#custom-elements-core-concepts:barred-from-constraint-validation-2
    // If the readonly attribute is specified on a form-associated custom element, the element is barred from constraint validation.
    if (html_element.is_form_associated_custom_element() && html_element.has_attribute(HTML::AttributeNames::readonly))
        return false;

    return true;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fv-valid
bool FormAssociatedElement::satisfies_its_constraints() const
{
    return !(
        suffering_from_being_missing() || suffering_from_a_type_mismatch() || suffering_from_a_pattern_mismatch() || suffering_from_being_too_long() || suffering_from_being_too_short() || suffering_from_an_underflow() || suffering_from_an_overflow() || suffering_from_a_step_mismatch() || suffering_from_bad_input() || suffering_from_a_custom_error());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fs-novalidate
bool FormAssociatedElement::novalidate_state() const
{
    // The no-validate state of an element is true if the element is a submit button ...
    if (!is_submit_button())
        return false;

    // ..., and the element's formnovalidate attribute is present, ...
    auto const& html_element = form_associated_element_to_html_element();
    if (html_element.has_attribute(HTML::AttributeNames::formnovalidate))
        return true;

    // ... or if the element's form owner's novalidate attribute is present, ...
    auto* form = this->form();
    if (form && form->has_attribute(HTML::AttributeNames::novalidate))
        return true;

    // ... and false otherwise.
    return false;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-missing
bool FormAssociatedElement::suffering_from_being_missing() const
{
    // When the setValidity() method sets valueMissing flag to true for a form-associated custom element.
    return face_validity_flags().value_missing;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-type-mismatch
bool FormAssociatedElement::suffering_from_a_type_mismatch() const
{
    // When the setValidity() method sets typeMismatch flag to true for a form-associated custom element.
    return face_validity_flags().type_mismatch;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-pattern-mismatch
bool FormAssociatedElement::suffering_from_a_pattern_mismatch() const
{
    // When the setValidity() method sets patternMismatch flag to true for a form-associated custom element.
    return face_validity_flags().pattern_mismatch;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-too-long
bool FormAssociatedElement::suffering_from_being_too_long() const
{
    // When the setValidity() method sets tooLong flag to true for a form-associated custom element.
    // FIXME: Implement this for non-FACEs.
    return face_validity_flags().too_long;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-too-short
bool FormAssociatedElement::suffering_from_being_too_short() const
{
    // When the setValidity() method sets tooShort flag to true for a form-associated custom element.
    // FIXME: Implement this for non-FACEs.
    return face_validity_flags().too_short;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-overflow
bool FormAssociatedElement::suffering_from_an_underflow() const
{
    // When the setValidity() method sets rangeUnderflow flag to true for a form-associated custom element.
    return face_validity_flags().range_underflow;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-overflow
bool FormAssociatedElement::suffering_from_an_overflow() const
{
    // When the setValidity() method sets rangeOverflow flag to true for a form-associated custom element.
    return face_validity_flags().range_overflow;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-step-mismatch
bool FormAssociatedElement::suffering_from_a_step_mismatch() const
{
    // When the setValidity() method sets stepMismatch flag to true for a form-associated custom element.
    return face_validity_flags().step_mismatch;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-bad-input
bool FormAssociatedElement::suffering_from_bad_input() const
{
    // When the setValidity() method sets badInput flag to true for a form-associated custom element.
    return face_validity_flags().bad_input;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-custom-error
bool FormAssociatedElement::suffering_from_a_custom_error() const
{
    // When a control's custom validity error message (as set by the element's setCustomValidity() method or ElementInternals's setValidity() method) is not the empty
    // string.
    auto const* rare_data = form_associated_rare_data();
    return rare_data && !rare_data->custom_validity_error_message.is_empty();
}

void FormAssociatedElement::set_face_validity_flags(Badge<ElementInternals>, ValidityStateFlags const& value)
{
    ensure_face_rare_data().validity_flags = value;
}

void FormAssociatedElement::set_face_validation_message(Badge<ElementInternals>, Utf16View value)
{
    ensure_face_rare_data().validation_message = Utf16String::from_utf16(value);
}

void FormAssociatedElement::set_face_validation_anchor(Badge<ElementInternals>, GC::Ptr<HTMLElement> value)
{
    ensure_face_rare_data().validation_anchor = value;
}

void FormAssociatedElement::set_face_submission_value(Badge<ElementInternals>, FACESubmissionValue const& value)
{
    ensure_face_rare_data().submission_value = value;
}

void FormAssociatedElement::set_face_state(Badge<ElementInternals>, FACESubmissionValue const& value)
{
    ensure_face_rare_data().state = value;
}

void FormAssociatedElement::RareData::visit_edges(JS::Cell::Visitor& visitor)
{
    if (!face_rare_data)
        return;

    face_rare_data->submission_value.visit(
        [&visitor](GC::Ref<FileAPI::File> file) {
            visitor.visit(file);
        },
        [](auto&) { });

    face_rare_data->state.visit(
        [&visitor](GC::Ref<FileAPI::File> file) {
            visitor.visit(file);
        },
        [](auto&) { });
}

void FormAssociatedTextControlElement::set_value_was_last_changed_by_user_edit(bool value)
{
    if (m_value_was_last_changed_by_user_edit == value)
        return;
    m_value_was_last_changed_by_user_edit = value;

    // NB: The minlength and maxlength constraints only apply to a value that a user edit changed last, so this can
    //     change which validity pseudo-classes match, even when the value itself stays the same.
    CSS::Invalidation::invalidate_style_after_validity_change(text_control_to_html_element());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
void FormAssociatedTextControlElement::relevant_value_was_changed()
{
    auto& element = text_control_to_html_element();
    if (static_cast<DOM::Element&>(element).dir() == DOM::Element::Dir::Auto)
        CSS::Invalidation::invalidate_style_after_directionality_change(element);

    m_line_move_inline_coordinate = {};
    auto the_relevant_value = relevant_value();
    auto relevant_value_length = the_relevant_value.length_in_code_units();

    // 1. If the element has a selection:
    // NB: A selection the user extended backward has its start past its end.
    if (m_selection_start != m_selection_end) {
        // 1. If the start of the selection is now past the end of the relevant value, set it to
        //    the end of the relevant value.
        if (m_selection_start > relevant_value_length)
            m_selection_start = relevant_value_length;

        // 2. If the end of the selection is now past the end of the relevant value, set it to the
        //    end of the relevant value.
        if (m_selection_end > relevant_value_length)
            m_selection_end = relevant_value_length;

        // 3. If the user agent does not support empty selection, and both the start and end of the
        //    selection are now pointing to the end of the relevant value, then instead set the
        //    element's text entry cursor position to the end of the relevant value, removing any
        //    selection.
        // NOTE: We support empty selections.
        return;
    }

    // 2. Otherwise, the element must have a text entry cursor position position. If it is now past
    //    the end of the relevant value, set it to the end of the relevant value.
    // NB: With no selection, m_selection_start and m_selection_end both hold the text entry cursor position.
    if (m_selection_start > relevant_value_length) {
        m_selection_start = relevant_value_length;
        m_selection_end = relevant_value_length;
    }
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::select()
{
    // 1. If this element is an input element, and either select() does not apply to this element
    //    or the corresponding control has no selectable text, return.
    auto& html_element = text_control_to_html_element();
    auto select_does_not_apply = [&] {
        auto* input_element = as_if<HTMLInputElement>(html_element);
        return input_element && (!input_element->select_applies() || !input_element->has_selectable_text());
    };
    if (select_does_not_apply())
        return {};

    // INTEROP: select() also focuses the control, without scrolling it into view. Sites rely on this to focus an
    //          input, e.g. Instagram's search box.
    html_element.focus({ .prevent_scroll = true });

    // AD-HOC: Focus event handlers may have changed the control's type, so check step 1 again.
    if (select_does_not_apply())
        return {};

    // 2. Set the selection range with 0 and infinity.
    set_the_selection_range(0, NumericLimits<WebIDL::UnsignedLong>::max());
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
Optional<WebIDL::UnsignedLong> FormAssociatedTextControlElement::selection_start_binding() const
{
    // 1. If this element is an input element, and selectionStart does not apply to this element, return null.
    auto const& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto const& input_element = static_cast<HTMLInputElement const&>(html_element);
        if (!input_element.selection_or_range_applies())
            return {};
    }

    // 2. If there is no selection, return the code unit offset within the relevant value to the character that
    //    immediately follows the text entry cursor.
    if (m_selection_start == m_selection_end) {
        return m_selection_start;
    }

    // 3. Return the code unit offset within the relevant value to the character that immediately follows the start of
    //    the selection.
    return m_selection_start < m_selection_end ? m_selection_start : m_selection_end;
}

WebIDL::UnsignedLong FormAssociatedTextControlElement::selection_start() const
{
    return m_selection_start < m_selection_end ? m_selection_start : m_selection_end;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection:dom-textarea/input-selectionstart-2
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_start_binding(Optional<WebIDL::UnsignedLong> const& value)
{
    // 1. If this element is an input element, and selectionStart does not apply to this element,
    //    throw an "InvalidStateError" DOMException.
    auto& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto& input_element = static_cast<HTMLInputElement&>(html_element);
        if (!input_element.selection_or_range_applies())
            return WebIDL::InvalidStateError::create("setSelectionStart does not apply to this input type"_utf16);
    }

    // 2. Let end be the value of this element's selectionEnd attribute.
    auto end = selection_end();

    // 3. If end is less than the given value, set end to the given value.
    if (value.has_value() && end < value.value())
        end = value.value();

    // 4. Set the selection range with the given value, end, and the value of this element's
    //    selectionDirection attribute.
    set_the_selection_range(value, end, selection_direction_state());
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
Optional<WebIDL::UnsignedLong> FormAssociatedTextControlElement::selection_end_binding() const
{
    // 1. If this element is an input element, and selectionEnd does not apply to this element, return
    //    null.
    auto const& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto const& input_element = static_cast<HTMLInputElement const&>(html_element);
        if (!input_element.selection_or_range_applies())
            return {};
    }

    // 2. If there is no selection, return the code unit offset within the relevant value to the
    //    character that immediately follows the text entry cursor.
    if (m_selection_start == m_selection_end) {
        return m_selection_start;
    }

    // 3. Return the code unit offset within the relevant value to the character that immediately
    //    follows the end of the selection.
    return m_selection_start < m_selection_end ? m_selection_end : m_selection_start;
}

WebIDL::UnsignedLong FormAssociatedTextControlElement::selection_end() const
{
    return m_selection_start < m_selection_end ? m_selection_end : m_selection_start;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection:dom-textarea/input-selectionend-3
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_end_binding(Optional<WebIDL::UnsignedLong> const& value)
{
    // 1. If this element is an input element, and selectionEnd does not apply to this element,
    //    throw an "InvalidStateError" DOMException.
    auto& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto& input_element = static_cast<HTMLInputElement&>(html_element);
        if (!input_element.selection_or_range_applies())
            return WebIDL::InvalidStateError::create("setSelectionEnd does not apply to this input type"_utf16);
    }

    // 2. Set the selection range with the value of this element's selectionStart attribute, the
    //    given value, and the value of this element's selectionDirection attribute.
    set_the_selection_range(selection_start(), value, selection_direction_state());
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
Optional<Utf16FlyString> FormAssociatedTextControlElement::selection_direction() const
{
    // 1. If this element is an input element, and selectionDirection does not apply to this
    //    element, return null.
    auto const& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element)) {
        auto const& input_element = static_cast<HTMLInputElement const&>(html_element);
        if (!input_element.selection_or_range_applies())
            return {};
    }

    // 2. Return this element's selection direction.
    switch (m_selection_direction) {
    case SelectionDirection::Forward:
        return "forward"_utf16_fly_string;
    case SelectionDirection::Backward:
        return "backward"_utf16_fly_string;
    case SelectionDirection::None:
        return "none"_utf16_fly_string;
    default:
        VERIFY_NOT_REACHED();
    }
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-direction
void FormAssociatedTextControlElement::set_selection_direction(Optional<Utf16String> const& direction)
{
    // To set the selection direction of an element to a given direction, update the element's
    // selection direction to the given direction, unless the direction is "none" and the
    // platform does not support that direction; in that case, update the element's selection
    // direction to "forward".
    m_selection_direction = string_to_selection_direction(optional_utf16_view(direction));
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_direction_binding(Optional<Utf16String> const& direction)
{
    // 1. If this element is an input element, and selectionDirection does not apply to this element,
    //    throw an "InvalidStateError" DOMException.
    TRY(validate_selection_direction_applies(*this));

    // 2. Set the selection range with the value of this element's selectionStart attribute, the value of this
    //    element's selectionEnd attribute, and the given value.
    set_the_selection_range(selection_start(), selection_end(), string_to_selection_direction(optional_utf16_view(direction)));
    return {};
}

WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_direction_binding(Utf16View direction)
{
    TRY(validate_selection_direction_applies(*this));

    set_the_selection_range(selection_start(), selection_end(), string_to_selection_direction(direction));
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_range_text_binding(Utf16View replacement)
{
    return set_range_text(replacement, selection_start(), selection_end());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_range_text(Utf16String const& replacement)
{
    // 3. If the method has only one argument, then let start and end have the values of the selectionStart attribute
    //    and the selectionEnd attribute respectively.
    return set_range_text(replacement.utf16_view(), selection_start(), selection_end());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_range_text_binding(Utf16View replacement, WebIDL::UnsignedLong start, WebIDL::UnsignedLong end, Bindings::SelectionMode selection_mode)
{
    auto& html_element = text_control_to_html_element();

    // 1. If this element is an input element, and setRangeText() does not apply to this element,
    //    throw an "InvalidStateError" DOMException.
    if (is<HTMLInputElement>(html_element) && !static_cast<HTMLInputElement&>(html_element).selection_or_range_applies())
        return WebIDL::InvalidStateError::create(HTML::relevant_realm(html_element), "setRangeText does not apply to this input type"_utf16);

    return set_range_text(replacement, start, end, selection_mode);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_range_text(Utf16View replacement, WebIDL::UnsignedLong start, WebIDL::UnsignedLong end, Bindings::SelectionMode selection_mode, SelectionSource selection_source)
{
    // 2. Set this element's dirty value flag to true.
    set_dirty_value_flag(true);

    // 3. If the method has only one argument, then let start and end have the values of the selectionStart attribute and the selectionEnd attribute respectively.
    //    Otherwise, let start, end have the values of the second and third arguments respectively.
    // NOTE: This is handled by the caller.

    // 4. If start is greater than end, then throw an "IndexSizeError" DOMException.
    if (start > end)
        return WebIDL::IndexSizeError::create("The start argument must be less than or equal to the end argument"_utf16);

    // 5. If start is greater than the length of the relevant value of the text control, then set it to the length of the relevant value of the text control.
    auto the_relevant_value = relevant_value();
    auto relevant_value_length = the_relevant_value.length_in_code_units();
    if (start > relevant_value_length)
        start = relevant_value_length;

    // 6. If end is greater than the length of the relevant value of the text control, then set it to the length of the relevant value of the text control.
    if (end > relevant_value_length)
        end = relevant_value_length;

    // NB: Edits, undo, and redo replace text through here too, so only a call from script is a script's change. And
    //     a replacement that leaves the value as it was doesn't change who changed it last.
    if (the_relevant_value.substring_view(start, end - start) != replacement)
        set_value_was_last_changed_by_user_edit(selection_source != SelectionSource::DOM);

    // 7. Let selection start be the current value of the selectionStart attribute.
    auto selection_start = this->selection_start();

    // 8. Let selection end be the current value of the selectionEnd attribute.
    auto selection_end = this->selection_end();

    // 9. If start is less than end, delete the sequence of code units within the element's relevant value starting with
    //    the code unit at the startth position and ending with the code unit at the (end-1)th position.
    if (start < end) {
        Utf16StringBuilder builder(the_relevant_value.length_in_code_units() - (end - start));
        builder.append(the_relevant_value.substring_view(0, start));
        builder.append(the_relevant_value.substring_view(end));

        the_relevant_value = builder.to_string();
    }

    // 10. Insert the value of the first argument into the text of the relevant value of the text control, immediately before the startth code unit.
    Utf16StringBuilder builder(the_relevant_value.length_in_code_units() + replacement.length_in_code_units());
    builder.append(the_relevant_value.substring_view(0, start));
    builder.append(replacement);
    builder.append(the_relevant_value.substring_view(start));

    the_relevant_value = builder.to_string();

    // NB: A cursor reveal that an earlier execCommand() edit left pending is for the cursor that edit placed, so reveal
    //     it while that cursor is still within the value, as setting the selection range does.
    if (m_cursor_reveal_after_edit == CursorRevealAfterEdit::Immediately)
        reveal_cursor_if_pending();

    // NB: Setting the relevant value clamps the selection to the new length, and the selection the last step sets
    //     would then seem unchanged, firing no select or selectionchange event. That step starts from the selection
    //     as it was, so keep it.
    auto selection_start_before = m_selection_start;
    auto selection_end_before = m_selection_end;
    auto selection_direction_before = m_selection_direction;
    TRY(set_relevant_value(the_relevant_value));
    m_selection_start = selection_start_before;
    m_selection_end = selection_end_before;
    m_selection_direction = selection_direction_before;

    // 11. Let new length be the length of the value of the first argument.
    auto new_length = replacement.length_in_code_units();

    // 12. Let new end be the sum of start and new length.
    auto new_end = start + new_length;

    // 13. Run the appropriate set of substeps from the following list:
    switch (selection_mode) {
    // If the fourth argument's value is "select"
    case SelectionMode::Select:
        // Let selection start be start.
        selection_start = start;

        // Let selection end be new end.
        selection_end = new_end;
        break;

    // If the fourth argument's value is "start"
    case SelectionMode::Start:
        // Let selection start and selection end be start.
        selection_start = start;
        selection_end = start;
        break;

    // If the fourth argument's value is "end"
    case SelectionMode::End:
        selection_start = new_end;
        selection_end = new_end;
        break;

    // If the fourth argument's value is "preserve"
    case SelectionMode::Preserve:
        // 1. Let old length be end minus start.
        auto old_length = end - start;

        // 2. Let delta be new length minus old length.
        auto delta = new_length - old_length;

        // 3. If selection start is greater than end, then increment it by delta.
        //    (If delta is negative, i.e. the new text is shorter than the old text, then this will decrease the value of selection start.)
        //    Otherwise: if selection start is greater than start, then set it to start.
        //    (This snaps the start of the selection to the start of the new text if it was in the middle of the text that it replaced.)
        if (selection_start > end)
            selection_start += delta;
        else if (selection_start > start)
            selection_start = start;

        // 4. If selection end is greater than end, then increment it by delta in the same way.
        //    Otherwise: if selection end is greater than start, then set it to new end.
        //    (This snaps the end of the selection to the end of the new text if it was in the middle of the text that it replaced.)
        if (selection_end > end)
            selection_end += delta;
        else if (selection_end > start)
            selection_end = new_end;
        break;
    }

    // 14. Set the selection range with selection start and selection end.
    set_the_selection_range(selection_start, selection_end, SelectionDirection::None, selection_source);

    // NB: A script's replacement ends typing coalescence in the editing history even when the selection ends up where
    //     it was, so the next typed text doesn't join the undo step of the text typed before it.
    if (selection_source == SelectionSource::DOM) {
        if (auto history = text_control_to_html_element().document().editing_history_if_exists())
            history->selection_changed();
    }

    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, Optional<Utf16String> const& direction)
{
    // 1. If this element is an input element, and setSelectionRange() does not apply to this
    //    element, throw an "InvalidStateError" DOMException.
    auto& html_element = text_control_to_html_element();
    if (is<HTMLInputElement>(html_element) && !static_cast<HTMLInputElement&>(html_element).selection_or_range_applies())
        return WebIDL::InvalidStateError::create("setSelectionRange does not apply to this input type"_utf16);

    // 2. Set the selection range with start, end, and direction.
    set_the_selection_range(start, end, string_to_selection_direction(optional_utf16_view(direction)));
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
void FormAssociatedTextControlElement::set_the_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction, SelectionSource source)
{
    // NB: A cursor reveal that an earlier execCommand() edit left pending is for the cursor that edit placed, so reveal
    //     it before the selection moves. Edits that execCommand() is making right now set the selection here too, and
    //     they keep their reveal pending.
    if (m_cursor_reveal_after_edit == CursorRevealAfterEdit::Immediately)
        reveal_cursor_if_pending();

    // 1. If start is null, let start be 0.
    start = start.value_or(0);

    // 2. If end is null, let end be 0.
    end = end.value_or(0);

    // 3. Set the selection of the text control to the sequence of code units within the relevant
    //    value starting with the code unit at the startth position (in logical order) and ending
    //    with the code unit at the (end-1)th position. Arguments greater than the length of the
    //    relevant value of the text control (including the special value infinity) must be treated
    //    as pointing at the end of the text control.
    auto the_relevant_value = relevant_value();
    auto relevant_value_length = the_relevant_value.length_in_code_units();

    auto new_selection_start = AK::min(start.value(), relevant_value_length);
    auto new_selection_end = AK::min(end.value(), relevant_value_length);

    //    If end is less than or equal to start, then the start of the selection and the end of the
    //    selection must both be placed immediately before the character with offset end. In UAs
    //    where there is no concept of an empty selection, this must set the cursor to be just
    //    before the character with offset end.
    new_selection_start = AK::min(new_selection_start, new_selection_end);

    // NB: m_selection_start and m_selection_end hold the anchor and the focus of the selection. The focus of a
    //     backward selection is its start, so that the user extends it from there.
    if (direction == SelectionDirection::Backward)
        swap(new_selection_start, new_selection_end);

    bool was_modified = m_selection_start != new_selection_start || m_selection_end != new_selection_end;
    m_selection_start = new_selection_start;
    m_selection_end = new_selection_end;
    m_selection_end_affinity = TextAffinity::Downstream;
    m_line_move_inline_coordinate = {};

    // 4. If direction is not identical to either "backward" or "forward", or if the direction
    //    argument was not given, set direction to "none".
    // NOTE: This is handled by the argument's default value and ::string_to_selection_direction().

    // 5. Set the selection direction of the text control to direction.
    was_modified |= m_selection_direction != direction;
    m_selection_direction = direction;

    // 6. If the previous steps caused the selection of the text control to be modified (in either
    //    extent or direction), then queue an element task on the user interaction task source
    //    given the element to fire an event named select at the element, with the bubbles attribute
    //    initialized to true.
    if (was_modified) {
        auto& html_element = text_control_to_html_element();

        // AD-HOC: We don't fire the event if the user moves the cursor without selecting any text, or if the cursor
        //         moves because the value changed (an edit, or the value setter). This is not in the spec but matches
        //         how other browsers behave.
        if (source == SelectionSource::DOM || (source == SelectionSource::UI && m_selection_start != m_selection_end)) {
            html_element.queue_an_element_task(Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(html_element), [](auto& html_element) {
                auto select_event = DOM::Event::create(
                    EventNames::select,
                    { .bubbles = true },
                    HighResolutionTime::current_high_resolution_time(relevant_global_object(html_element)));
                static_cast<DOM::EventTarget*>(&html_element)->dispatch_event(select_event);
            }));
        }

        // NB: A selection change ends typing coalescence in the editing history, unless it was
        //     made by the recorded edit itself or by history application.
        if (auto history = html_element.document().editing_history_if_exists())
            history->selection_changed();

        selection_was_changed(source);
    }
}

void FormAssociatedTextControlElement::handle_insert(Utf16FlyString const& input_type, Utf16View data)
{
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || !static_cast<FormAssociatedElement&>(text_control_to_html_element()).is_mutable())
        return;

    // NB: A script can insert text on its own, such as with execCommand(), and that is not the user typing.
    if (!text_control_to_html_element().document().is_inside_script_edit_on_its_own()) {
        if (auto* input = as_if<HTMLInputElement>(text_control_to_html_element()))
            input->user_typed_in_web_authentication_field();
        else if (auto* textarea = as_if<HTMLTextAreaElement>(text_control_to_html_element()))
            textarea->user_typed_in_web_authentication_field();
    }

    Utf16View data_for_insertion = data;
    Optional<Utf16String> truncated_data_for_insertion;

    if (auto max_length = text_node->max_length(); max_length.has_value()) {
        auto remaining_length = *max_length - text_node->length_in_utf16_code_units();
        if (remaining_length < data.length_in_code_units()) {
            truncated_data_for_insertion = Utf16String::from_utf16(data.substring_view(0, remaining_length));
            data_for_insertion = truncated_data_for_insertion->utf16_view();
        }
    }

    auto selection_start = this->selection_start();
    auto selection_end = this->selection_end();

    // Record the edit on the document's editing history so the user can undo it. Pastes never
    // coalesce with typing, like in the editing host path.
    auto& html_element = text_control_to_html_element();
    auto category = first_is_one_of(input_type, UIEvents::InputTypes::insertFromPaste, UIEvents::InputTypes::insertReplacementText)
        ? Editing::UndoStep::Category::Other
        : Editing::UndoStep::Category::Insertion;
    auto history = html_element.document().editing_history();
    history->begin_recording(html_element, category);
    auto old_value = relevant_value();
    auto old_text_node_data = text_node->data();
    auto clamped_start = min(selection_start, old_value.length_in_code_units());
    auto clamped_end = min(selection_end, old_value.length_in_code_units());
    auto removed_data = Utf16String::from_utf16(old_value.substring_view(clamped_start, clamped_end - clamped_start));

    {
        Editing::EditingHistory::ProxyMutationScope proxy_scope { html_element };
        MUST(set_range_text(data_for_insertion, selection_start, selection_end, Bindings::SelectionMode::End, SelectionSource::ValueChange));
    }

    if (auto step = history->undo_step_being_recorded(); step) {
        if (removed_data.utf16_view() != data_for_insertion) {
            step->add_command(html_element.heap().allocate<Editing::ReplaceDataCommand>(
                *text_node, clamped_start, removed_data, Utf16String::from_utf16(data_for_insertion)));
        }
        if (input_type == UIEvents::InputTypes::insertLineBreak || input_type == UIEvents::InputTypes::insertParagraph)
            step->set_closes_after_next_merge();
    }
    history->end_recording();

    // The input event's data attribute is only set for certain input types according to:
    // https://w3c.github.io/input-events/#overview
    Optional<Utf16String> data_for_input_event;
    if (first_is_one_of(input_type, UIEvents::InputTypes::insertText, UIEvents::InputTypes::insertCompositionText, UIEvents::InputTypes::insertFromPaste, UIEvents::InputTypes::insertReplacementText))
        data_for_input_event = Utf16String::from_utf16(data_for_insertion);

    // NB: Typing into a control that is at its maximum length changes nothing. A listener for the input event may undo
    //     the edit, so this checks before it runs.
    if (!html_element.document().had_user_edits() && text_node->data() != old_text_node_data)
        html_element.document().did_make_user_edit();
    did_edit_text_node(input_type, data_for_input_event, old_value);
    html_element.document().spell_check_controller().did_user_edit(html_element);
    html_element.document().writing_suggestion_controller().did_user_edit(html_element);
    reveal_cursor_after_edit();
}

GC::Ptr<DOM::StaticRange> FormAssociatedTextControlElement::deletion_target_range(Utf16FlyString const& input_type)
{
    auto text = form_associated_element_to_text_node();
    if (!text || !static_cast<FormAssociatedElement&>(text_control_to_html_element()).is_mutable())
        return nullptr;
    auto start = min(selection_start(), text->length());
    auto end = min(selection_end(), text->length());
    if (start == end) {
        if (input_type == UIEvents::InputTypes::deleteContentBackward) {
            start = text->grapheme_segmenter().previous_boundary(start).value_or(start);
        } else if (input_type == UIEvents::InputTypes::deleteContentForward) {
            end = text->grapheme_segmenter().next_boundary(end).value_or(end);
        } else if (input_type == UIEvents::InputTypes::deleteWordBackward) {
            while (true) {
                auto boundary = text->word_segmenter().previous_boundary(start);
                if (!boundary.has_value())
                    break;
                auto word = text->data().substring_view(*boundary, start - *boundary);
                start = *boundary;
                if (!Unicode::Segmenter::should_continue_beyond_word(word))
                    break;
            }
        } else if (input_type == UIEvents::InputTypes::deleteWordForward) {
            while (true) {
                auto boundary = text->word_segmenter().next_boundary(end);
                if (!boundary.has_value())
                    break;
                auto word = text->data().substring_view(end, *boundary - end);
                end = *boundary;
                if (!Unicode::Segmenter::should_continue_beyond_word(word))
                    break;
            }
        } else if (input_type == UIEvents::InputTypes::deleteHardLineForward) {
            auto value = text->data().utf16_view();
            while (end < text->length() && value.code_unit_at(end) != '\n')
                ++end;
            if (start == end && end < text->length())
                ++end;
        }
    }
    if (start == end)
        return nullptr;
    return text->heap().allocate<DOM::StaticRange>(*text, start, *text, end);
}

void FormAssociatedTextControlElement::handle_delete(Utf16FlyString const& input_type, [[maybe_unused]] DispatchInputEvent dispatch_input_event)
{
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || !static_cast<FormAssociatedElement&>(text_control_to_html_element()).is_mutable())
        return;

    auto range = deletion_target_range(input_type);
    if (!range)
        return;
    auto selection_start = range->start_offset();
    auto selection_end = range->end_offset();

    // Record the edit on the document's editing history so the user can undo it. Backward and
    // forward deletion runs coalesce separately, and cuts never coalesce, like in the editing
    // host path.
    auto& html_element = text_control_to_html_element();
    auto category = Editing::UndoStep::Category::Other;
    if (input_type == UIEvents::InputTypes::deleteContentBackward)
        category = Editing::UndoStep::Category::BackwardDeletion;
    else if (input_type == UIEvents::InputTypes::deleteContentForward)
        category = Editing::UndoStep::Category::ForwardDeletion;
    auto history = html_element.document().editing_history();
    history->begin_recording(html_element, category);
    auto old_value = relevant_value();
    auto old_text_node_data = text_node->data();
    auto clamped_start = min(selection_start, old_value.length_in_code_units());
    auto clamped_end = min(selection_end, old_value.length_in_code_units());
    auto removed_data = Utf16String::from_utf16(old_value.substring_view(clamped_start, clamped_end - clamped_start));

    {
        Editing::EditingHistory::ProxyMutationScope proxy_scope { html_element };
        MUST(set_range_text({}, selection_start, selection_end, Bindings::SelectionMode::End, SelectionSource::ValueChange));
    }

    if (auto step = history->undo_step_being_recorded(); step && !removed_data.is_empty()) {
        step->add_command(html_element.heap().allocate<Editing::ReplaceDataCommand>(
            *text_node, clamped_start, removed_data, Utf16String {}));
    }
    history->end_recording();

    // NB: Deleting at the start or end of a control changes nothing. A listener for the input event may undo the edit,
    //     so this checks before it runs.
    if (!html_element.document().had_user_edits() && text_node->data() != old_text_node_data)
        html_element.document().did_make_user_edit();
    did_edit_text_node(input_type, {}, old_value);
    html_element.document().spell_check_controller().did_user_edit(html_element);
    html_element.document().writing_suggestion_controller().did_user_edit(html_element);
    reveal_cursor_after_edit();
}

Optional<Utf16String> FormAssociatedTextControlElement::selected_text_for_stringifier() const
{
    // https://w3c.github.io/selection-api/#dom-selection-stringifier
    // Used for clipboard copy and window.getSelection().toString() when this element is active.
    size_t start = this->selection_start();
    size_t end = this->selection_end();
    if (start >= end)
        return {};

    return Utf16String::from_utf16(relevant_value().substring_view(start, end - start));
}

void FormAssociatedTextControlElement::collapse_selection_to_offset(size_t position, TextAffinity affinity)
{
    move_selection_end_to(position, affinity, CollapseSelection::Yes);
}

void FormAssociatedTextControlElement::move_selection_end_to(size_t offset, TextAffinity affinity, CollapseSelection collapse)
{
    if (m_selection_end != offset || m_selection_end_affinity != affinity || (collapse == CollapseSelection::Yes && m_selection_start != offset))
        m_line_move_inline_coordinate = {};
    if (collapse == CollapseSelection::Yes)
        m_selection_start = offset;
    m_selection_end = offset;
    m_selection_end_affinity = affinity;
    if (collapse == CollapseSelection::Yes || m_selection_start == m_selection_end)
        m_selection_direction = SelectionDirection::None;
    else
        m_selection_direction = m_selection_end < m_selection_start ? SelectionDirection::Backward : SelectionDirection::Forward;

    // NB: Caret movement ends typing coalescence in the editing history.
    if (auto history = text_control_to_html_element().document().editing_history_if_exists())
        history->selection_changed();
}

void FormAssociatedTextControlElement::reveal_cursor_after_edit()
{
    // NB: Only the focused text control reveals its cursor in the rendering update, so a control that lost focus during
    //     the edit reveals it right away.
    if (m_cursor_reveal_after_edit == CursorRevealAfterEdit::InNextRenderingUpdate && text_control_to_html_element().is_focused()) {
        m_has_pending_cursor_reveal = true;
        return;
    }
    scroll_cursor_into_view();
}

void FormAssociatedTextControlElement::reveal_cursor_if_pending()
{
    if (m_has_pending_cursor_reveal)
        scroll_cursor_into_view();
}

void FormAssociatedTextControlElement::scroll_cursor_into_view()
{
    m_has_pending_cursor_reveal = false;

    auto& element = text_control_to_html_element();
    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout(DOM::UpdateLayoutReason::ScrollCursorIntoView);

    auto text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;

    // https://drafts.csswg.org/css-ui-4/#input-rules
    // * The content is clipped in the block direction to the padding edge
    auto scroll_block_direction = is<HTMLInputElement>(element)
        ? Painting::ScrollBlockDirection::No
        : Painting::ScrollBlockDirection::Yes;
    Painting::scroll_text_offset_into_view(read, *text_node, m_selection_end, m_selection_end_affinity, scroll_block_direction);
}

void FormAssociatedTextControlElement::selection_was_changed(SelectionSource source)
{
    auto& element = text_control_to_html_element();
    if (auto* input_element = as_if<HTMLInputElement>(element)) {
        schedule_a_selectionchange_event(*input_element, element.document());
    } else if (auto* text_area_element = as_if<HTMLTextAreaElement>(element)) {
        schedule_a_selectionchange_event(*text_area_element, element.document());
    } else {
        VERIFY_NOT_REACHED();
    }

    if (auto* controller = element.document().spell_check_controller_if_exists())
        controller->did_change_selection();
    if (auto* controller = element.document().writing_suggestion_controller_if_exists())
        controller->did_change_selection();

    // NB: Called during selection change handling, layout may be stale. The render state finds the text's box as it
    //     applies the repaint, so the change reads nothing of it.
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || !text_node->has_layout_box())
        return;

    if (m_selection_start == m_selection_end)
        text_node->document().reset_cursor_blink_cycle();
    text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    // AD-HOC: Only scroll the cursor into view for UI-driven selection changes (like keyboard input). Programmatic
    //         changes (input.value, setSelectionRange) do not cause the cursor to scroll into view. This matches the
    //         behavior of other browsers.
    if (source == SelectionSource::UI) {
        auto navigable = element.document().navigable();
        if (navigable && !navigable->event_handler().is_handling_mouse_selection())
            scroll_cursor_into_view();
    }
}

void FormAssociatedTextControlElement::select_all()
{
    auto text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    set_the_selection_range(0, text_node->length());
    selection_was_changed(SelectionSource::UI);
}

GC::Ptr<DOM::Node> FormAssociatedTextControlElement::mouse_selection_scope()
{
    return form_associated_element_to_text_node();
}

void FormAssociatedTextControlElement::set_selection_anchor(GC::Ref<DOM::Node> anchor_node, size_t anchor_offset, TextAffinity affinity)
{
    auto editing_host_manager = text_control_to_html_element().document().editing_host_manager();
    editing_host_manager->set_selection_anchor(anchor_node, anchor_offset);
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || anchor_node != text_node)
        return;
    collapse_selection_to_offset(anchor_offset, affinity);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::set_selection_focus(GC::Ref<DOM::Node> focus_node, size_t focus_offset, TextAffinity affinity)
{
    auto editing_host_manager = text_control_to_html_element().document().editing_host_manager();
    editing_host_manager->set_selection_focus(focus_node, focus_offset);
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || focus_node != text_node)
        return;
    move_selection_end_to(focus_offset, affinity, CollapseSelection::No);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_to_start(CollapseSelection collapse)
{
    auto text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    move_selection_end_to(0, TextAffinity::Downstream, collapse);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_to_end(CollapseSelection collapse)
{
    auto text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    move_selection_end_to(text_node->length(), TextAffinity::Downstream, collapse);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement movement, CollapseSelection collapse, CSSPixels page_distance)
{
    auto text = form_associated_element_to_text_node();
    if (!text)
        return;
    auto& document = text_control_to_html_element().document();
    Layout::ForcedReadScope read { document };
    document.update_layout_if_needed_for_node(*text, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto const* layout_node = text->layout_node(read);
    if (!layout_node)
        return;
    Layout::RustFFI::FfiTextCaretMove move;
    Layout::RustFFI::render_state_text_caret_move(layout_node->document_host(), Layout::Node::slot_id(layout_node),
        m_selection_end, m_selection_end_affinity == TextAffinity::Downstream, text->length(), movement,
        { .has_value = m_line_move_inline_coordinate.has_value(), .value = m_line_move_inline_coordinate.value_or(0) },
        page_distance, &move);
    if (!move.found)
        return;
    move_selection_end_to(move.offset, move.downstream ? TextAffinity::Downstream : TextAffinity::Upstream, collapse);
    if (move.inline_coordinate.has_value)
        m_line_move_inline_coordinate = move.inline_coordinate.value;
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_to_start_of_current_line(CollapseSelection collapse)
{
    move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement::LineStart, collapse);
}

void FormAssociatedTextControlElement::move_cursor_to_end_of_current_line(CollapseSelection collapse)
{
    move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement::LineEnd, collapse);
}

void FormAssociatedTextControlElement::move_cursor_to_start_of_paragraph(CollapseSelection collapse)
{
    auto text = form_associated_element_to_text_node();
    if (!text)
        return;
    auto value = text->data().utf16_view();
    auto offset = min(static_cast<size_t>(m_selection_end), value.length_in_code_units());
    while (offset > 0 && value.code_unit_at(offset - 1) != '\n')
        --offset;
    move_selection_end_to(offset, TextAffinity::Downstream, collapse);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_to_end_of_paragraph(CollapseSelection collapse)
{
    auto text = form_associated_element_to_text_node();
    if (!text)
        return;
    auto value = text->data().utf16_view();
    auto offset = min(static_cast<size_t>(m_selection_end), value.length_in_code_units());
    while (offset < value.length_in_code_units() && value.code_unit_at(offset) != '\n')
        ++offset;
    move_selection_end_to(offset, TextAffinity::Downstream, collapse);
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::move_cursor_by_page(bool forward, CollapseSelection collapse)
{
    auto& element = text_control_to_html_element();
    TemporaryExecutionContext temporary_execution_context { element.document().relevant_settings_object() };
    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout_if_needed_for_node(element, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto* layout = element.layout_node(read);
    auto window = element.document().window();
    if (!layout || !window)
        return;
    auto page_height = min(Painting::absolute_padding_box_rect(*layout).height().to_int(), window->inner_height());
    if (page_height <= 0)
        return;
    auto distance = static_cast<i32>(page_height * 0.875);
#ifdef AK_OS_MACOS
    distance = max(distance, page_height - 40);
#endif
    distance = max(distance, 1);

    // NB: Moving the cursor by a page scrolls the text control by the same page, so the cursor keeps its place in the
    //     view. Extending the selection by a page only reveals its end, as any selection change does.
    if (collapse == CollapseSelection::Yes)
        element.set_scroll_top(element.scroll_top() + (forward ? distance : -distance));

    move_cursor_on_lines(forward ? Layout::RustFFI::FfiTextCaretMovement::NextPage : Layout::RustFFI::FfiTextCaretMovement::PreviousPage, collapse, distance);
}

void FormAssociatedTextControlElement::move_cursor_to_physical_line_boundary(bool left, CollapseSelection collapse)
{
    move_cursor_on_lines(left ? Layout::RustFFI::FfiTextCaretMovement::LineLeft : Layout::RustFFI::FfiTextCaretMovement::LineRight, collapse);
}

void FormAssociatedTextControlElement::increment_cursor_position_offset(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    // If there is a selection range, collapse to the end (max) of that range without moving forward
    if (collapse == CollapseSelection::Yes && (m_selection_start != m_selection_end)) {
        collapse_selection_to_offset(max(m_selection_start, m_selection_end));
    }
    // Otherwise, move forward if possible
    else if (auto new_position = Selection::location_after_character_step(*text_node, m_selection_end, m_selection_end_affinity, Selection::SelectionDirection::Forward); new_position.has_value()) {
        move_selection_end_to(new_position->offset, new_position->affinity, collapse);
    }
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::decrement_cursor_position_offset(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    // If there is a selection range, collapse to the start (min) of that range without moving backward
    if (collapse == CollapseSelection::Yes && (m_selection_start != m_selection_end)) {
        collapse_selection_to_offset(min(m_selection_start, m_selection_end));
    }
    // Otherwise, move backward if possible
    else if (auto new_position = Selection::location_after_character_step(*text_node, m_selection_end, m_selection_end_affinity, Selection::SelectionDirection::Backward); new_position.has_value()) {
        move_selection_end_to(new_position->offset, new_position->affinity, collapse);
    }
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::increment_cursor_position_to_next_word(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;

    while (true) {
        if (auto offset = text_node->word_segmenter().next_boundary(m_selection_end); offset.has_value()) {
            auto word = text_node->data().substring_view(m_selection_end, *offset - m_selection_end);
            move_selection_end_to(*offset, TextAffinity::Downstream, collapse);
            if (Unicode::Segmenter::should_continue_beyond_word(word))
                continue;
        }
        break;
    }

    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::decrement_cursor_position_to_previous_word(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;

    while (true) {
        if (auto offset = text_node->word_segmenter().previous_boundary(m_selection_end); offset.has_value()) {
            auto word = text_node->data().substring_view(*offset, m_selection_end - *offset);
            move_selection_end_to(*offset, TextAffinity::Downstream, collapse);
            if (Unicode::Segmenter::should_continue_beyond_word(word))
                continue;
        }
        break;
    }

    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::increment_cursor_position_to_next_line(CollapseSelection collapse)
{
    move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement::NextLine, collapse);
}

void FormAssociatedTextControlElement::decrement_cursor_position_to_previous_line(CollapseSelection collapse)
{
    move_cursor_on_lines(Layout::RustFFI::FfiTextCaretMovement::PreviousLine, collapse);
}

GC::Ptr<DOM::Position> FormAssociatedTextControlElement::cursor_position() const
{
    auto node = form_associated_element_to_text_node();
    if (!node)
        return nullptr;
    if (m_selection_start != m_selection_end)
        return nullptr;
    return DOM::Position::create(const_cast<DOM::Text&>(*node), m_selection_start, m_selection_end_affinity);
}

GC::Ref<JS::Cell> FormAssociatedTextControlElement::as_cell()
{
    return text_control_to_html_element();
}

}

namespace Web::DOM {

template<>
HTML::FormAssociatedTextControlElement* Node::fast_as<HTML::FormAssociatedTextControlElement>()
{
    if (auto* input = as_if<HTML::HTMLInputElement>(*this))
        return input;
    if (auto* textarea = as_if<HTML::HTMLTextAreaElement>(*this))
        return textarea;
    return nullptr;
}

template<>
HTML::FormAssociatedTextControlElement const* Node::fast_as<HTML::FormAssociatedTextControlElement>() const
{
    return const_cast<Node&>(*this).fast_as<HTML::FormAssociatedTextControlElement>();
}

}
