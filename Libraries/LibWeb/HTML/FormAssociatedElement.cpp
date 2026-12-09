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
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

FormAssociatedElement::FACERareData& FormAssociatedElement::ensure_face_rare_data()
{
    auto& face_rare_data = form_associated_element_to_html_element().ensure_form_associated_rare_data().face_rare_data;
    if (!face_rare_data)
        face_rare_data = make<FACERareData>();
    return *face_rare_data;
}

FormAssociatedElement::FACERareData const& FormAssociatedElement::face_rare_data() const
{
    static NeverDestroyed<FACERareData> empty_data;
    auto const* rare_data = form_associated_element_to_html_element().form_associated_rare_data();
    return rare_data && rare_data->face_rare_data ? *rare_data->face_rare_data : *empty_data;
}

// NB: libweb_rust keeps the form owner, see Rust/src/html/form_owner.rs.
HTMLFormElement* FormAssociatedElement::form()
{
    return static_cast<HTMLFormElement*>(const_cast<DOM::Node*>(DOM::RustFFI::rust_html_form_owner(&form_associated_element_to_html_element())));
}

HTMLFormElement const* FormAssociatedElement::form() const
{
    return static_cast<HTMLFormElement const*>(DOM::RustFFI::rust_html_form_owner(&form_associated_element_to_html_element()));
}

FormAssociatedElement::FACESubmissionValue const& FormAssociatedElement::face_submission_value() const
{
    return face_rare_data().submission_value;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
// NB: libweb_rust works out whether a form control is disabled, see Rust/src/html/form_controls.rs.
bool FormAssociatedElement::is_button() const
{
    return DOM::RustFFI::rust_html_is_button(&form_associated_element_to_html_element());
}

Optional<Utf16String> FormAssociatedElement::optional_value_from_rust() const
{
    if (auto raw = DOM::RustFFI::rust_html_optional_value(&form_associated_element_to_html_element()))
        return Utf16String::adopt_raw(raw);
    return {};
}

bool FormAssociatedElement::enabled() const
{
    return !DOM::RustFFI::rust_html_is_disabled_form_control(&form_associated_element_to_html_element());
}

void FormAssociatedElement::reposition_associated_elements_after_move(Badge<DOM::Element>, DOM::Node& moved_subtree_root)
{
    DOM::RustFFI::rust_html_reposition_associated_elements_after_move(&moved_subtree_root);
}

void FormAssociatedElement::submit_button_state_changed()
{
    DOM::RustFFI::rust_html_submit_button_state_changed(&form_associated_element_to_html_element());
}

bool FormAssociatedElement::is_submit_button() const
{
    return DOM::RustFFI::rust_html_is_submit_button(&form_associated_element_to_html_element());
}

HTMLElement& FormAssociatedElement::form_associated_element_to_html_element()
{
    return static_cast<HTMLElement&>(*this);
}

Utf16String FormAssociatedElement::form_value() const
{
    return form_associated_element_to_html_element().form_value();
}

Optional<Utf16String> FormAssociatedElement::optional_value() const
{
    return form_associated_element_to_html_element().optional_value();
}

void FormAssociatedElement::clear_algorithm()
{
    form_associated_element_to_html_element().clear_algorithm();
}

bool FormAssociatedElement::is_mutable() const
{
    return form_associated_element_to_html_element().is_mutable();
}

bool FormAssociatedElement::is_candidate_for_constraint_validation() const
{
    return DOM::RustFFI::rust_html_is_candidate_for_constraint_validation(&form_associated_element_to_html_element());
}

bool FormAssociatedElement::satisfies_its_constraints() const
{
    return DOM::RustFFI::rust_html_satisfies_its_constraints(&form_associated_element_to_html_element());
}

// NB: Reports the problems with the constraints of this element to the user, as the report validity steps and the
//     interactive validation of the constraints of a form do.
bool FormAssociatedElement::show_validation_message()
{
    auto& element = form_associated_element_to_html_element();
    auto validation_anchor = face_rare_data().validation_anchor.ptr();
    auto& anchor = validation_anchor ? *validation_anchor : element;
    if (!anchor.check_visibility({}))
        return false;
    DOM::RustFFI::rust_html_run_focusing_steps(&anchor, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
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
    auto message = Utf16String::adopt_raw(DOM::RustFFI::rust_html_validation_message_to_show(&element));
    if (message.is_empty())
        return false;
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&anchor, &rect);
    auto position = navigable->to_page_position(CSSPixelPoint { rect.left(), rect.bottom() });
    document.page().client().page_did_show_validation_message(navigable->local_root()->id(), position, move(message));
    return true;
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

void FormAssociatedElement::RareData::visit_edges(GC::Cell::Visitor& visitor)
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
    if (value_was_last_changed_by_user_edit() == value)
        return;
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, value);

    // NB: The minlength and maxlength constraints only apply to a value that a user edit changed last, so this can
    //     change which validity pseudo-classes match, even when the value itself stays the same.
    CSS::Invalidation::invalidate_style_after_validity_change(text_control_to_html_element());
}

// NB: libweb_rust keeps the selection and runs the APIs of the selection, see Rust/src/html/text_control.rs.
static_assert(to_underlying(SelectionDirection::Forward) == DOM::RustFFI::SELECTION_DIRECTION_FORWARD);
static_assert(to_underlying(SelectionDirection::Backward) == DOM::RustFFI::SELECTION_DIRECTION_BACKWARD);
static_assert(to_underlying(SelectionDirection::None) == DOM::RustFFI::SELECTION_DIRECTION_NONE);
static_assert(to_underlying(TextAffinity::Downstream) == DOM::RustFFI::TEXT_AFFINITY_DOWNSTREAM);
static_assert(to_underlying(SelectionSource::UI) == to_underlying(DOM::RustFFI::SelectionSource::Ui));
static_assert(to_underlying(SelectionSource::DOM) == to_underlying(DOM::RustFFI::SelectionSource::Dom));
static_assert(to_underlying(SelectionSource::ValueChange) == to_underlying(DOM::RustFFI::SelectionSource::ValueChange));
static_assert(to_underlying(Bindings::SelectionMode::Select) == to_underlying(DOM::RustFFI::SelectionMode::Select));
static_assert(to_underlying(Bindings::SelectionMode::Start) == to_underlying(DOM::RustFFI::SelectionMode::Start));
static_assert(to_underlying(Bindings::SelectionMode::End) == to_underlying(DOM::RustFFI::SelectionMode::End));
static_assert(to_underlying(Bindings::SelectionMode::Preserve) == to_underlying(DOM::RustFFI::SelectionMode::Preserve));

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
Utf16String FormAssociatedTextControlElement::relevant_value() const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_text_control_relevant_value(&text_control_to_html_element()));
}

void FormAssociatedTextControlElement::relevant_value_was_changed()
{
    DOM::RustFFI::rust_html_text_control_relevant_value_was_changed(&text_control_to_html_element());
}

void FormAssociatedTextControlElement::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_text_node);
}

bool FormAssociatedTextControlElement::selection_applies() const
{
    auto const* input_element = as_if<HTMLInputElement>(text_control_to_html_element());
    return !input_element || input_element->selection_or_range_applies();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
WebIDL::ExceptionOr<void> FormAssociatedTextControlElement::set_range_text(Utf16View replacement, WebIDL::UnsignedLong start, WebIDL::UnsignedLong end, Bindings::SelectionMode selection_mode, SelectionSource selection_source)
{
    // NB: The steps write the new value into the text node that shows it.
    if (!replacement.is_empty())
        ensure_text_node();
    if (!DOM::RustFFI::rust_html_text_control_set_range_text(&text_control_to_html_element(), Utf16String::from_utf16(replacement).into_raw(), start, end, static_cast<DOM::RustFFI::SelectionMode>(selection_mode), static_cast<DOM::RustFFI::SelectionSource>(selection_source)))
        return WebIDL::IndexSizeError::create("The start argument must be less than or equal to the end argument"_utf16);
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
    auto selection_direction = SelectionDirection::None;
    if (direction.has_value() && *direction == u"forward"sv)
        selection_direction = SelectionDirection::Forward;
    else if (direction.has_value() && *direction == u"backward"sv)
        selection_direction = SelectionDirection::Backward;
    set_the_selection_range(start, end, selection_direction);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
void FormAssociatedTextControlElement::set_the_selection_range(Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection direction, SelectionSource source)
{
    DOM::RustFFI::rust_html_text_control_set_the_selection_range(&text_control_to_html_element(), start.has_value(), start.value_or(0), end.has_value(), end.value_or(0), to_underlying(direction), static_cast<DOM::RustFFI::SelectionSource>(source));
}

void FormAssociatedTextControlElement::run_text_control_step(DOM::RustFFI::TextControlStep step, bool flag, SelectionSource source)
{
    auto& html_element = text_control_to_html_element();
    switch (step) {
    case DOM::RustFFI::TextControlStep::ScrollCursorIntoView:
        scroll_cursor_into_view();
        return;
    case DOM::RustFFI::TextControlStep::SelectionWasChanged:
        if (flag) {
            html_element.queue_an_element_task(Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(html_element), [](auto& html_element) {
                auto select_event = DOM::Event::create(
                    EventNames::select,
                    { .bubbles = true },
                    HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(html_element)));
                static_cast<DOM::EventTarget*>(&html_element)->dispatch_event(select_event);
            }));
        }

        // NB: A selection change ends typing coalescence in the editing history, unless it was
        //     made by the recorded edit itself or by history application.
        if (auto history = html_element.document().editing_history_if_exists())
            history->selection_changed();

        selection_was_changed(source);
        return;
    case DOM::RustFFI::TextControlStep::EndTypingCoalescence:
        if (auto history = html_element.document().editing_history_if_exists())
            history->selection_changed();
        return;
    case DOM::RustFFI::TextControlStep::InvalidateStyleAfterDirectionalityChange:
        CSS::Invalidation::invalidate_style_after_directionality_change(html_element);
        return;
    case DOM::RustFFI::TextControlStep::FocusWithoutScrolling:
        html_element.focus({ .prevent_scroll = true });
        return;
    }
    VERIFY_NOT_REACHED();
}

void FormAssociatedTextControlElement::user_interacted_with_web_authentication_field()
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS, true);
    if (!DOM::RustFFI::rust_html_autocomplete_credential_type_is_webauthn(&text_control_to_html_element()))
        return;
    auto& document = text_control_to_html_element().document();
    document.page().client().page_did_focus_web_authentication_field(document.id());
}

void FormAssociatedTextControlElement::web_authentication_field_received_focus(FocusTrigger trigger)
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS, false);
    // NB: Only on focus that the user gave with the pointer or the keyboard. A page can focus a control in many ways
    //     without the user, such as with autofocus, with a fragment or with the activation of a label.
    if (trigger == FocusTrigger::Click || trigger == FocusTrigger::Key)
        user_interacted_with_web_authentication_field();
}

void FormAssociatedTextControlElement::conditional_web_authentication_request_started()
{
    // NB: A page can start its request when the user is already in the control, such as from the focus event. The
    //     browser process heard of the focus before it had a request to offer credentials for, so it hears again.
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS))
        user_interacted_with_web_authentication_field();
}

void FormAssociatedTextControlElement::user_typed_in_web_authentication_field()
{
    if (!has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS))
        user_interacted_with_web_authentication_field();
}

Optional<CSSPixels> FormAssociatedTextControlElement::line_move_inline_coordinate() const
{
    if (!has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE))
        return {};
    return CSSPixels::from_raw(m_text_control_core.line_move_inline_coordinate);
}

void FormAssociatedTextControlElement::set_line_move_inline_coordinate(Optional<CSSPixels> coordinate)
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, coordinate.has_value());
    m_text_control_core.line_move_inline_coordinate = coordinate.has_value() ? coordinate->raw_value() : 0;
}

void FormAssociatedTextControlElement::handle_insert(Utf16FlyString const& input_type, Utf16View data)
{
    auto text_node = ensure_text_node();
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

// https://w3c.github.io/selection-api/#dom-selection-stringifier
// NB: Used for clipboard copy and window.getSelection().toString() when this element is active.
Optional<Utf16String> FormAssociatedTextControlElement::selected_text_for_stringifier() const
{
    if (auto raw = DOM::RustFFI::rust_html_text_control_selected_text_for_stringifier(&text_control_to_html_element()))
        return Utf16String::adopt_raw(raw);
    return {};
}

void FormAssociatedTextControlElement::collapse_selection_to_offset(size_t position, TextAffinity affinity)
{
    move_selection_end_to(position, affinity, CollapseSelection::Yes);
}

void FormAssociatedTextControlElement::move_selection_end_to(size_t offset, TextAffinity affinity, CollapseSelection collapse)
{
    auto& core = m_text_control_core;
    if (core.selection_end != offset || selection_end_affinity() != affinity || (collapse == CollapseSelection::Yes && core.selection_start != offset))
        set_line_move_inline_coordinate({});
    if (collapse == CollapseSelection::Yes)
        core.selection_start = offset;
    core.selection_end = offset;
    core.selection_end_affinity = to_underlying(affinity);
    if (collapse == CollapseSelection::Yes || core.selection_start == core.selection_end)
        core.selection_direction = to_underlying(SelectionDirection::None);
    else
        core.selection_direction = to_underlying(core.selection_end < core.selection_start ? SelectionDirection::Backward : SelectionDirection::Forward);

    // NB: Caret movement ends typing coalescence in the editing history.
    if (auto history = text_control_to_html_element().document().editing_history_if_exists())
        history->selection_changed();
}

void FormAssociatedTextControlElement::reveal_cursor_after_edit()
{
    // NB: Only the focused text control reveals its cursor in the rendering update, so a control that lost focus during
    //     the edit reveals it right away.
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE) && text_control_to_html_element().is_focused()) {
        set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, true);
        return;
    }
    scroll_cursor_into_view();
}

void FormAssociatedTextControlElement::reveal_cursor_if_pending()
{
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL))
        scroll_cursor_into_view();
}

void FormAssociatedTextControlElement::scroll_cursor_into_view()
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL, false);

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
    Painting::scroll_text_offset_into_view(read, *text_node, m_text_control_core.selection_end, selection_end_affinity(), scroll_block_direction);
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

    if (element.document().page().accessibility_interested() && element.is_focused())
        element.document().page().client().page_did_change_accessibility_tree();

    if (auto* controller = element.document().spell_check_controller_if_exists())
        controller->did_change_selection();
    if (auto* controller = element.document().writing_suggestion_controller_if_exists())
        controller->did_change_selection();

    // NB: Called during selection change handling, layout may be stale. The render state finds the text's box as it
    //     applies the repaint, so the change reads nothing of it.
    auto text_node = form_associated_element_to_text_node();
    if (!text_node || !text_node->has_layout_box())
        return;

    if (m_text_control_core.selection_start == m_text_control_core.selection_end)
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
        m_text_control_core.selection_end, selection_end_affinity() == TextAffinity::Downstream, text->length(), movement,
        { .has_value = line_move_inline_coordinate().has_value(), .value = line_move_inline_coordinate().value_or(0) },
        page_distance, &move);
    if (!move.found)
        return;
    move_selection_end_to(move.offset, move.downstream ? TextAffinity::Downstream : TextAffinity::Upstream, collapse);
    if (move.inline_coordinate.has_value)
        set_line_move_inline_coordinate(move.inline_coordinate.value);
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
    auto offset = min(static_cast<size_t>(m_text_control_core.selection_end), value.length_in_code_units());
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
    auto offset = min(static_cast<size_t>(m_text_control_core.selection_end), value.length_in_code_units());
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
        DOM::RustFFI::rust_dom_element_set_scroll_position(&element, DOM::RustFFI::LayoutMetric::ScrollTop, DOM::RustFFI::rust_dom_element_layout_metric(&element, DOM::RustFFI::LayoutMetric::ScrollTop) + (forward ? distance : -distance));

    move_cursor_on_lines(forward ? Layout::RustFFI::FfiTextCaretMovement::NextPage : Layout::RustFFI::FfiTextCaretMovement::PreviousPage, collapse, distance);
}

void FormAssociatedTextControlElement::move_cursor_to_physical_line_boundary(bool left, CollapseSelection collapse)
{
    move_cursor_on_lines(left ? Layout::RustFFI::FfiTextCaretMovement::LineLeft : Layout::RustFFI::FfiTextCaretMovement::LineRight, collapse);
}

// One grapheme step in the text. At a soft wrap, the offset has a caret position at the end of the earlier line and at
// the start of the next, and a step visits both.
static Optional<DOM::RustFFI::CaretLocation> location_after_character_step(DOM::Text& text, size_t offset, TextAffinity affinity, DOM::RustFFI::SelectionDirection direction)
{
    auto& document = text.document();
    Layout::ForcedReadScope read { document };
    DOM::RustFFI::CaretLocation location {};
    if (!DOM::RustFFI::rust_selection_location_after_character_step(&document, document.layout_node_arena().host(), read, &text, offset, affinity == TextAffinity::Downstream, direction, &location))
        return {};
    return location;
}

void FormAssociatedTextControlElement::increment_cursor_position_offset(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    // If there is a selection range, collapse to the end (max) of that range without moving forward
    if (collapse == CollapseSelection::Yes && (m_text_control_core.selection_start != m_text_control_core.selection_end)) {
        collapse_selection_to_offset(max(m_text_control_core.selection_start, m_text_control_core.selection_end));
    }
    // Otherwise, move forward if possible
    else if (auto new_position = location_after_character_step(*text_node, m_text_control_core.selection_end, selection_end_affinity(), DOM::RustFFI::SelectionDirection::Forward); new_position.has_value()) {
        move_selection_end_to(new_position->offset, new_position->downstream ? TextAffinity::Downstream : TextAffinity::Upstream, collapse);
    }
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::decrement_cursor_position_offset(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;
    // If there is a selection range, collapse to the start (min) of that range without moving backward
    if (collapse == CollapseSelection::Yes && (m_text_control_core.selection_start != m_text_control_core.selection_end)) {
        collapse_selection_to_offset(min(m_text_control_core.selection_start, m_text_control_core.selection_end));
    }
    // Otherwise, move backward if possible
    else if (auto new_position = location_after_character_step(*text_node, m_text_control_core.selection_end, selection_end_affinity(), DOM::RustFFI::SelectionDirection::Backward); new_position.has_value()) {
        move_selection_end_to(new_position->offset, new_position->downstream ? TextAffinity::Downstream : TextAffinity::Upstream, collapse);
    }
    selection_was_changed(SelectionSource::UI);
}

void FormAssociatedTextControlElement::increment_cursor_position_to_next_word(CollapseSelection collapse)
{
    auto const text_node = form_associated_element_to_text_node();
    if (!text_node)
        return;

    while (true) {
        if (auto offset = text_node->word_segmenter().next_boundary(m_text_control_core.selection_end); offset.has_value()) {
            auto word = text_node->data().substring_view(m_text_control_core.selection_end, *offset - m_text_control_core.selection_end);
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
        if (auto offset = text_node->word_segmenter().previous_boundary(m_text_control_core.selection_end); offset.has_value()) {
            auto word = text_node->data().substring_view(*offset, m_text_control_core.selection_end - *offset);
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
    if (m_text_control_core.selection_start != m_text_control_core.selection_end)
        return nullptr;
    return DOM::Position::create(const_cast<DOM::Text&>(*node), m_text_control_core.selection_start, selection_end_affinity());
}

GC::Ref<GC::Cell> FormAssociatedTextControlElement::as_cell()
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
