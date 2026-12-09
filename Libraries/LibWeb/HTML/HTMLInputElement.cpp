/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Fernando Kiotheka <fer@k6a.dev>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026, Michiel Nijenhuis <michielmitsjol@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Utf16StringBuilder.h>
#include <LibCore/MimeData.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/Invalidation/PseudoClassInvalidator.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/SelectorMatching.h>
#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/ColorFunctionStyleValue.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLDataListElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

// NB: Keep the element from growing; its state moves to Rust over time.
static_assert(sizeof(HTMLInputElement) == 256);

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name, DOM::EventInit const& event_init = {})
{
    return DOM::Event::create(
        event_name,
        event_init,
        HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element)));
}

// https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm
// NB: libweb_rust invokes the value sanitization algorithm, see Rust/src/html/input_state.rs. It hands back the string
//     it was given where the algorithm leaves it as it is, so passing a string it can adopt costs no copy.
static Utf16String sanitize_value(HTMLInputElement const& input, Utf16String value)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_input_value_sanitization_algorithm(&input, move(value).into_raw()));
}

HTMLInputElement::HTMLInputElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: The element keeps its type attribute state in its core, which libweb_rust reads, see
    //     Rust/src/dom/element_core.rs.
    static_assert(to_underlying(TypeAttributeState::Hidden) == DOM::RustFFI::INPUT_TYPE_STATE_HIDDEN);
    static_assert(to_underlying(TypeAttributeState::Text) == DOM::RustFFI::INPUT_TYPE_STATE_TEXT);
    static_assert(to_underlying(TypeAttributeState::Search) == DOM::RustFFI::INPUT_TYPE_STATE_SEARCH);
    static_assert(to_underlying(TypeAttributeState::Telephone) == DOM::RustFFI::INPUT_TYPE_STATE_TELEPHONE);
    static_assert(to_underlying(TypeAttributeState::URL) == DOM::RustFFI::INPUT_TYPE_STATE_URL);
    static_assert(to_underlying(TypeAttributeState::Email) == DOM::RustFFI::INPUT_TYPE_STATE_EMAIL);
    static_assert(to_underlying(TypeAttributeState::Password) == DOM::RustFFI::INPUT_TYPE_STATE_PASSWORD);
    static_assert(to_underlying(TypeAttributeState::Date) == DOM::RustFFI::INPUT_TYPE_STATE_DATE);
    static_assert(to_underlying(TypeAttributeState::Month) == DOM::RustFFI::INPUT_TYPE_STATE_MONTH);
    static_assert(to_underlying(TypeAttributeState::Week) == DOM::RustFFI::INPUT_TYPE_STATE_WEEK);
    static_assert(to_underlying(TypeAttributeState::Time) == DOM::RustFFI::INPUT_TYPE_STATE_TIME);
    static_assert(to_underlying(TypeAttributeState::LocalDateAndTime) == DOM::RustFFI::INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME);
    static_assert(to_underlying(TypeAttributeState::Number) == DOM::RustFFI::INPUT_TYPE_STATE_NUMBER);
    static_assert(to_underlying(TypeAttributeState::Checkbox) == DOM::RustFFI::INPUT_TYPE_STATE_CHECKBOX);
    static_assert(to_underlying(TypeAttributeState::RadioButton) == DOM::RustFFI::INPUT_TYPE_STATE_RADIO_BUTTON);
    static_assert(to_underlying(TypeAttributeState::FileUpload) == DOM::RustFFI::INPUT_TYPE_STATE_FILE_UPLOAD);
    static_assert(to_underlying(TypeAttributeState::SubmitButton) == DOM::RustFFI::INPUT_TYPE_STATE_SUBMIT_BUTTON);
    static_assert(to_underlying(TypeAttributeState::ImageButton) == DOM::RustFFI::INPUT_TYPE_STATE_IMAGE_BUTTON);
    static_assert(to_underlying(TypeAttributeState::ResetButton) == DOM::RustFFI::INPUT_TYPE_STATE_RESET_BUTTON);
    static_assert(to_underlying(TypeAttributeState::Button) == DOM::RustFFI::INPUT_TYPE_STATE_BUTTON);
    set_class_state(to_underlying(TypeAttributeState::Text));

    // NB: libweb_rust finds the TextControlCore of the element right after its HTMLElement base and the pointer to the
    //     table of virtual functions of its FormAssociatedTextControlElement base, see Rust/src/html/text_control.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLInputElement, m_text_control_core) == sizeof(DOM::RustFFI::HTMLElementPrefix) + sizeof(void*));
    static_assert(offsetof(HTMLInputElement, m_text_node) == sizeof(DOM::RustFFI::HTMLElementPrefix) + sizeof(void*) + sizeof(DOM::RustFFI::TextControlCore));
    // NB: libweb_rust finds the RadioButtonGroupMembership of the element right after the pointer to the text node, see
    //     Rust/src/html/radio_button_group.rs.
    static_assert(offsetof(HTMLInputElement, m_radio_button_group_membership) == offsetof(HTMLInputElement, m_text_node) + sizeof(void*));
#pragma GCC diagnostic pop
}

HTMLInputElement::~HTMLInputElement() = default;

// `:user-valid` and `:user-invalid` turn on the first time the user has interacted with the
// control, which no attribute and no value says. The style engine is told what the element now
// holds rather than asking.
void HTMLInputElement::set_user_validity(bool flag)
{
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY) == flag)
        return;
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY, flag);
    CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

void HTMLInputElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    if (auto const* text_input_parts = m_text_input_parts.ptr()) {
        visitor.visit(text_input_parts->inner_text_element);
        visitor.visit(text_input_parts->placeholder_element);
        visitor.visit(text_input_parts->placeholder_text_node);
    }
    FormAssociatedTextControlElement::visit_edges(visitor);
    if (auto const* state = m_type_specific_state.ptr()) {
        visitor.visit(state->date_time_fields_container);
        for (auto const& field : state->date_time_fields)
            visitor.visit(field.element);
        visitor.visit(state->slider_runnable_track);
        visitor.visit(state->slider_progress_element);
        visitor.visit(state->slider_thumb_container);
        visitor.visit(state->slider_thumb);
        visitor.visit(state->slider_ticks_element);
        state->image_button_image_provider.visit_edges(visitor);
        visitor.visit(state->image_button_alt_text_node);
        visitor.visit(state->resource_request);
        visitor.visit(state->color_well_element);
        visitor.visit(state->file_button);
        visitor.visit(state->file_label);
        visitor.visit(state->selected_files);
        visitor.visit(state->search_clear_button);
        visitor.visit(state->up_button_element);
        visitor.visit(state->down_button_element);
    }
    visitor.visit(m_radio_button_group_membership.legacy_pre_activation_behavior_checked_element_in_group);
    visitor.visit(m_radio_button_group_membership.scope);
}

void HTMLInputElement::finalize()
{
    Base::finalize();
    if (auto* state = m_type_specific_state.ptr())
        state->image_button_image_provider.unregister_with_decoded_image_data_if_needed();
}

HTMLInputElement::TextInputParts& HTMLInputElement::ensure_text_input_parts()
{
    if (!m_text_input_parts)
        m_text_input_parts = make<TextInputParts>();
    return *m_text_input_parts;
}

HTMLInputElement::TypeSpecificState& HTMLInputElement::ensure_type_specific_state()
{
    if (!m_type_specific_state)
        m_type_specific_state = make<TypeSpecificState>(*this);
    return *m_type_specific_state;
}

Layout::ImageProvider const& HTMLInputElement::image_button_image_provider() const
{
    return const_cast<HTMLInputElement&>(*this).ensure_type_specific_state().image_button_image_provider;
}

void HTMLInputElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    if (auto* state = m_type_specific_state.ptr(); state && state->load_event_delayer.has_value())
        state->load_event_delayer.emplace(document());

    // NB: See handle_src_attribute().
    if (old_document.is_temporary_document_for_fragment_parsing()) {
        if (auto src = attribute(AttributeNames::src); src.has_value())
            handle_src_attribute(*src).release_value_but_fixme_should_propagate_errors();
    }
}

void HTMLInputElement::set_being_activated(bool activated)
{
    Base::set_being_activated(activated);
    if (first_is_one_of(type_state(), TypeAttributeState::Checkbox, TypeAttributeState::RadioButton)) {
        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
    }
}

CSS::ElementBoxKind HTMLInputElement::box_kind() const
{
    switch (type_state()) {
    case TypeAttributeState::Hidden:
        return CSS::ElementBoxKind::NoBox;
    // NOTE: Image inputs are `appearance: none` per the default UA style, but they still need an image box, or no
    //       image will get loaded.
    case TypeAttributeState::ImageButton:
        if (image_button_renders_as_alt_text() && !image_button_alternative_text().is_empty())
            return CSS::ElementBoxKind::FromDisplay;
        return CSS::ElementBoxKind::Image;
    case TypeAttributeState::SubmitButton:
    case TypeAttributeState::Button:
    case TypeAttributeState::ResetButton:
        return CSS::ElementBoxKind::InputButton;
    case TypeAttributeState::Checkbox:
        return CSS::ElementBoxKind::InputCheckBox;
    case TypeAttributeState::RadioButton:
        return CSS::ElementBoxKind::InputRadioButton;
    case TypeAttributeState::Range:
        return CSS::ElementBoxKind::InputRange;
    case TypeAttributeState::Color:
    case TypeAttributeState::FileUpload:
        return CSS::ElementBoxKind::FromDisplay;
    default:
        return CSS::ElementBoxKind::InputText;
    }
}

void HTMLInputElement::set_checked(bool checked)
{
    // NB: libweb_rust sets the checkedness and keeps the radio button groups, see Rust/src/html/radio_button_group.rs.
    DOM::RustFFI::rust_html_input_set_checkedness(this, checked);
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
bool HTMLInputElement::indeterminate() const
{
    // The indeterminate getter steps are to return this's indeterminateness.
    return has_text_control_flag(DOM::RustFFI::INPUT_INDETERMINATE);
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
void HTMLInputElement::set_indeterminate(bool value)
{
    // The indeterminate setter steps are to set this's indeterminateness to the given value.
    // NB: libweb_rust sets it, see Rust/src/html/radio_button_group.rs.
    DOM::RustFFI::rust_html_input_set_indeterminateness(this, value);
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-list
GC::Ptr<HTMLDataListElement const> HTMLInputElement::list() const
{
    // The list IDL attribute must return the current suggestions source element, if any, or null otherwise.
    if (auto data_list_element = suggestions_source_element(); data_list_element.has_value())
        return *data_list_element;

    return nullptr;
}

// https://html.spec.whatwg.org/multipage/input.html#concept-input-list
Optional<GC::Ref<HTMLDataListElement const>> HTMLInputElement::suggestions_source_element() const
{
    // The suggestions source element is the first element in the tree in tree order to have an ID equal to the value of the list attribute,
    // if that element is a datalist element. If there is no list attribute, or if there is no element with that ID,
    // or if the first element with that ID is not a datalist element, then there is no suggestions source element.
    Optional<GC::Ref<HTMLDataListElement const>> result;
    if (auto list_attribute_value = get_attribute(HTML::AttributeNames::list); list_attribute_value.has_value()) {
        root().for_each_in_inclusive_subtree_of_type<DOM::Element>([&](auto& element) {
            if (element.id() == *list_attribute_value) {
                if (auto data_list_element = as_if<HTMLDataListElement>(element))
                    result = *data_list_element;

                return TraversalDecision::Break;
            }

            return TraversalDecision::Continue;
        });
    }

    return result;
}

// https://html.spec.whatwg.org/multipage/input.html#compiled-pattern-regular-expression
Optional<regex::ECMAScriptRegex> HTMLInputElement::compiled_pattern_regular_expression() const
{
    // 1. If the element does not have a pattern attribute specified, then return nothing. The element has no compiled pattern regular expression.
    auto maybe_pattern = get_attribute(HTML::AttributeNames::pattern);
    if (!maybe_pattern.has_value())
        return {};

    // 2. Let pattern be the value of the pattern attribute of the element.
    auto pattern = maybe_pattern.release_value();

    // 3. Let regexpCompletion be RegExpCreate(pattern, "v").
    regex::ECMAScriptCompileFlags compile_flags {};
    compile_flags.unicode_sets = true;
    auto regexp_completion = regex::ECMAScriptRegex::compile(pattern.utf16_view(), compile_flags);

    // 4. If regexpCompletion is an abrupt completion, then return nothing. The element has no compiled pattern regular expression.
    if (regexp_completion.is_error())
        return {};

    // 5. Let anchoredPattern be the string "^(?:", followed by pattern, followed by ")$".
    Utf16StringBuilder anchored_pattern_builder;
    anchored_pattern_builder.append_ascii("^(?:"sv);
    anchored_pattern_builder.append(pattern.utf16_view());
    anchored_pattern_builder.append_ascii(")$"sv);
    auto anchored_pattern = anchored_pattern_builder.to_string();

    // 6. Return ! RegExpCreate(anchoredPattern, "v").
    auto anchored = regex::ECMAScriptRegex::compile(anchored_pattern.utf16_view(), compile_flags);
    if (anchored.is_error())
        return {};
    return anchored.release_value();
}

// NB: A file input elides the name of its one selected file, or the text that says no file is selected, in the middle
//     of its line, which keeps the name's extension in view.
bool HTMLInputElement::should_apply_middle_ellipsis() const
{
    if (type_state() != TypeAttributeState::FileUpload)
        return false;
    auto const* state = m_type_specific_state.ptr();
    return !state || !state->selected_files || state->selected_files->length() <= 1;
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
GC::Ptr<FileAPI::FileList> HTMLInputElement::files()
{
    // On getting, if the IDL attribute applies, it must return a FileList object that represents the current selected files.
    //  The same object must be returned until the list of selected files changes.
    // If the IDL attribute does not apply, then it must instead return null.
    if (type_state() != TypeAttributeState::FileUpload)
        return nullptr;

    auto& state = ensure_type_specific_state();
    if (!state.selected_files)
        state.selected_files = FileAPI::FileList::create();
    return state.selected_files;
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
void HTMLInputElement::set_files(GC::Ptr<FileAPI::FileList> files)
{
    // 1. If the IDL attribute does not apply or the given value is null, then return.
    if (type_state() != TypeAttributeState::FileUpload || files == nullptr)
        return;

    // 2. Replace the element's selected files with the given value.
    ensure_type_specific_state().selected_files = files;
    update_file_input_shadow_tree();
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-accept
FileFilter HTMLInputElement::parse_accept_attribute() const
{
    FileFilter filter;

    // If specified, the attribute must consist of a set of comma-separated tokens, each of which must be an ASCII
    // case-insensitive match for one of the following:
    auto accept = attribute(HTML::AttributeNames::accept).value_or({});

    accept.for_each_split_view(',', SplitBehavior::Nothing, [&](Utf16View value) {
        // The string "audio/*"
        //     Indicates that sound files are accepted.
        if (value.equals_ignoring_ascii_case(u"audio/*"sv))
            filter.add_filter(FileFilter::FileType::Audio);

        // The string "video/*"
        //     Indicates that video files are accepted.
        else if (value.equals_ignoring_ascii_case(u"video/*"sv))
            filter.add_filter(FileFilter::FileType::Video);

        // The string "image/*"
        //     Indicates that image files are accepted.
        else if (value.equals_ignoring_ascii_case(u"image/*"sv))
            filter.add_filter(FileFilter::FileType::Image);

        // A valid MIME type string with no parameters
        //     Indicates that files of the specified type are accepted.
        else if (auto mime_type = MimeSniff::MimeType::parse(value); mime_type.has_value() && mime_type->parameters().is_empty())
            filter.add_filter(FileFilter::MimeType { Utf16String::from_ascii_without_validation(mime_type->essence().bytes()) });

        // A string whose first character is a U+002E FULL STOP character (.)
        //     Indicates that files with the specified file extension are accepted.
        else if (value.starts_with('.'))
            filter.add_filter(FileFilter::Extension { Utf16String::from_utf16(value.substring_view(1)) });

        return IterationDecision::Continue;
    });

    return filter;
}

// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
void HTMLInputElement::show_the_picker_if_applicable()
{
    // To show the picker, if applicable for an input element element:

    // 1. If element's relevant global object does not have transient activation, then return.
    auto* relevant_window = as_if<Window>(*document().relevant_global_event_target());
    if (!relevant_window)
        return;
    if (!relevant_window->has_transient_activation())
        return;

    // 2. If element is not mutable, then return.
    if (!is_mutable())
        return;

    // 3. Consume user activation given element's relevant global object.
    relevant_window->consume_user_activation();

    // 4. If element does not support a picker, then return.
    if (!supports_a_picker())
        return;

    // 5. If element is an input element and element's type attribute is in the File Upload state, then run these steps in parallel:
    if (type_state() == TypeAttributeState::FileUpload) {
        // NOTE: These steps cannot be fully implemented here, and must be done in the PageClient when the response comes back from the PageHost
        //       See: ViewImplementation::on_request_file_picker, Page::did_request_file_picker(), Page::file_picker_closed()

        // 1. Optionally, wait until any prior execution of this algorithm has terminated.
        // FIXME: 2. Let dismissed be the result of WebDriver BiDi file dialog opened with element.
        bool dismissed = false;
        // 3. If dismissed is false:
        if (!dismissed) {
            // 1. Display a prompt to the user requesting that the user specify some files.
            //    If the multiple attribute is not set on element, there must be no more than one file selected;
            //    otherwise, any number may be selected.
            //    Files can be from the filesystem or created on the fly, e.g., a picture taken from a camera connected
            //    to the user's device.
            // 2. Wait for the user to have made their selection.
            auto accepted_file_types = parse_accept_attribute();
            auto allow_multiple_files = has_attribute(HTML::AttributeNames::multiple) ? AllowMultipleFiles::Yes : AllowMultipleFiles::No;
            auto weak_element = GC::Weak<HTMLInputElement> { *this };

            set_is_open(true);
            document().page().did_request_file_picker(weak_element, accepted_file_types, allow_multiple_files);
        }
        // 4. If dismissed is true or if the user dismissed the prompt without changing their selection,
        //    then queue an element task on the user interaction task source given element to fire an event named cancel at element,
        //    with the bubbles attribute initialized to true.
        else {
            // FIXME: Handle the "dismissed is true" case here.
        }
        // 5. Otherwise, update the file selection for element.
    }

    // 6. Otherwise, the user agent should show the relevant user interface for selecting a value for element, in the
    //    way it normally would when the user interacts with the control.
    //    When showing such a user interface, it must respect the requirements stated in the relevant parts of the
    //    specification for how element behaves given its type attribute state. (For example, various sections describe
    //    restrictions on the resulting value string.)
    //    This step can have side effects, such as closing other pickers that were previously shown by this algorithm.
    //    (If this closes a file selection picker, then per the above that will lead to firing either input and change
    //    events, or a cancel event.)
    else {
        if (type_state() == TypeAttributeState::Color) {
            auto weak_element = GC::Weak<HTMLInputElement> { *this };
            set_is_open(true);
            document().page().did_request_color_picker(weak_element, value_as_color());
        } else if (has_date_picker()) {
            auto weak_element = GC::Weak<HTMLInputElement> { *this };
            set_is_open(true);
            document().page().did_request_date_picker(weak_element, type().to_utf16_string(), value(),
                get_attribute(AttributeNames::min).value_or({}), get_attribute(AttributeNames::max).value_or({}));
        }
    }
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker
WebIDL::ExceptionOr<void> HTMLInputElement::show_picker()
{
    // The showPicker() method steps are:

    // 1. If this is not mutable, then throw an "InvalidStateError" DOMException.
    if (!is_mutable())
        return WebIDL::InvalidStateError::create("Element is not mutable"_utf16);

    // 2. If this's relevant settings object's origin is not same origin with this's relevant settings object's top-level origin,
    // and this's type attribute is not in the File Upload state or Color state, then throw a "SecurityError" DOMException.
    // NOTE: File and Color inputs are exempted from this check for historical reason: their input activation behavior also shows their pickers,
    //       and has never been guarded by an origin check.
    if (!relevant_settings_object(*this).origin().is_same_origin(relevant_settings_object(*this).top_level_origin.value())
        && type_state() != TypeAttributeState::FileUpload && type_state() != TypeAttributeState::Color) {
        return WebIDL::SecurityError::create("Cross origin pickers are not allowed"_utf16);
    }

    // 3. If this's relevant global object does not have transient activation, then throw a "NotAllowedError" DOMException.
    auto* relevant_window = as_if<Window>(*document().relevant_global_event_target());
    if (!relevant_window || !relevant_window->has_transient_activation()) {
        return WebIDL::NotAllowedError::create("Too long since user activation to show picker"_utf16);
    }

    // 4. Show the picker, if applicable, for this.
    show_the_picker_if_applicable();
    return {};
}

// https://html.spec.whatwg.org/multipage/input.html#input-activation-behavior
WebIDL::ExceptionOr<void> HTMLInputElement::run_input_activation_behavior(DOM::Event const& event)
{
    if (type_state() == TypeAttributeState::Checkbox || type_state() == TypeAttributeState::RadioButton) {
        // 1. If the element is not connected, then return.
        if (!is_connected())
            return {};

        // INTEROP: Browsers do not fire input and change events at a radio button that was already checked before it
        //          was activated.
        if (type_state() == TypeAttributeState::RadioButton && has_text_control_flag(DOM::RustFFI::INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR))
            return {};

        // INTEROP: The spec doesn't set user validity here, but other engines count a user's click on a checkbox or radio
        //          button as interaction with it.
        if (event.is_trusted())
            set_user_validity(true);

        // 2. Fire an event named input at the element with the bubbles and composed attributes initialized to true.
        auto input_event = create_event_for_element(*this, HTML::EventNames::input);
        input_event->set_bubbles(true);
        input_event->set_composed(true);
        dispatch_event(input_event);

        // 3. Fire an event named change at the element with the bubbles attribute initialized to true.
        auto change_event = create_event_for_element(*this, HTML::EventNames::change);
        change_event->set_bubbles(true);
        dispatch_event(*change_event);
    }
    // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit)
    else if (type_state() == TypeAttributeState::SubmitButton) {
        GC::Ptr<HTMLFormElement> form;

        // The input element represents a button that, when activated, submits the form.
        if (is_actually_disabled())
            return {};

        // 1. If the element does not have a form owner, then return.
        if (!(form = this->form()))
            return {};

        // 2. If the element's node document is not fully active, then return.
        if (!document().is_fully_active())
            return {};

        // 3. Submit the element's form owner from the element with userInvolvement set to event's user navigation involvement.
        submit_form(*form, *this, user_navigation_involvement(event));
    } else if (type_state() == TypeAttributeState::FileUpload || type_state() == TypeAttributeState::Color) {
        show_the_picker_if_applicable();
    }
    // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):input-activation-behavior
    else if (type_state() == TypeAttributeState::ImageButton) {
        // 1. If the element does not have a form owner, then return.
        auto* form = this->form();
        if (!form)
            return {};

        // 2. If the element's node document is not fully active, then return.
        if (!document().is_fully_active())
            return {};

        // 3. If the user activated the control while explicitly selecting a coordinate, then set the element's selected
        //    coordinate to that coordinate.
        if (auto mouse_event = UIEvents::mouse_event_attributes(event); mouse_event.has_value() && event.is_trusted()) {
            CSSPixels x { mouse_event->offset_x };
            CSSPixels y { mouse_event->offset_y };

            ensure_type_specific_state().selected_coordinate = { x.to_int(), y.to_int() };
        }

        // 4. Submit the element's form owner from the element with userInvolvement set to event's user navigation involvement.
        submit_form(*form, *this, user_navigation_involvement(event));
    }
    // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset)
    else if (type_state() == TypeAttributeState::ResetButton) {
        // The input element represents a button that, when activated, resets the form.
        if (is_actually_disabled())
            return {};

        // 1. If the element does not have a form owner, then return.
        auto* form = this->form();
        if (!form)
            return {};

        // 2. If the element's node document is not fully active, then return.
        if (!document().is_fully_active())
            return {};

        // 3. Reset the form owner from the element.
        reset_form(*form);
    }

    return {};
}

void HTMLInputElement::did_edit_text_node(Utf16FlyString const& input_type, Optional<Utf16String> const& data, Utf16View previous_value)
{
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, true);
    if (relevant_value() != previous_value)
        set_value_was_last_changed_by_user_edit(true);
    set_has_uncommitted_changes(true);

    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    user_interaction_did_change_input_value(input_type, data);
}

void HTMLInputElement::did_pick_color(Optional<Color> picked_color, ColorPickerUpdateState state)
{
    if (type_state() == TypeAttributeState::Color && picked_color.has_value()) {
        // then when the user changes the element's value
        set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, true);
        m_text_control_core.value = value_sanitization_algorithm(picked_color->to_utf16_string_without_alpha());

        update_color_well_element();

        // the user agent must queue an element task on the user interaction task source
        user_interaction_did_change_input_value();

        if (state == ColorPickerUpdateState::Closed) {
            set_is_open(false);

            // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
            // [...] any time the user commits the change, the user agent must queue an element task on the user interaction task source given the input element to
            // https://github.com/whatwg/html/issues/1080
            // INTEROP: Other engines synchronously notify script when the user commits the change.

            // set its user validity to true
            set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY, true);

            // AD-HOC: Setting the user validity changes which of the :user-valid and :user-invalid pseudo-classes match.
            CSS::Invalidation::invalidate_style_after_validity_change(*this);

            // and fire an event named change at the input element, with the bubbles attribute initialized to true.
            auto change_event = create_event_for_element(*this, HTML::EventNames::change);
            change_event->set_bubbles(true);
            dispatch_event(*change_event);
        }
    }
}

void HTMLInputElement::did_dismiss_color_picker(Optional<Utf16String> value_before_picker)
{
    set_is_open(false);

    if (type_state() != TypeAttributeState::Color || !value_before_picker.has_value())
        return;

    // The alpha or colorspace attribute can have changed since the picker opened.
    auto restored_value = value_sanitization_algorithm(*value_before_picker);
    if (restored_value == value())
        return;

    m_text_control_core.value = move(restored_value);
    update_color_well_element();
    user_interaction_did_change_input_value();
}

void HTMLInputElement::did_select_files(Span<SelectedFile> selected_files, MultipleHandling multiple_handling)
{
    set_is_open(false);

    // https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
    // 4. If the user dismissed the prompt without changing their selection, then queue an element task on the user
    //    interaction task source given element to fire an event named cancel at element, with the bubbles attribute
    //    initialized to true.
    if (selected_files.is_empty()) {
        queue_an_element_task(HTML::Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            self.dispatch_event(create_event_for_element(self, HTML::EventNames::cancel, { .bubbles = true }));
        }));

        return;
    }

    auto files = FileAPI::FileList::create();

    for (auto& selected_file : selected_files) {
        auto contents = selected_file.take_contents();
        if (contents.is_error()) {
            warnln("Unable to read selected file {}: {}", selected_file.name(), contents.error());
            return;
        }

        // FIXME: The FileAPI should use ByteString for file names.
        auto file_name = selected_file.name();

        // INTEROP: Other engines take the type of a selected file from its name, and leave it empty when the name does
        //          not say. Sniffing the contents would type an SVG image as text/plain.
        auto mime_type = Core::guess_mime_type_based_on_filename(file_name.to_utf8());
        if (mime_type == "application/octet-stream"sv || mime_type.starts_with("extra/"sv))
            mime_type = {};

        auto file = FileAPI::File::create(contents.value(), file_name, Utf16String::from_ascii_without_validation(mime_type.bytes()), selected_file.last_modified());
        files->add_file(file);
    }

    // https://html.spec.whatwg.org/multipage/input.html#update-the-file-selection
    // 1. Queue an element task on the user interaction task source given element and the following steps:
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines perform these steps synchronously once the file picker closes.
    auto multiple = has_attribute(HTML::AttributeNames::multiple);

    // 1. Update element's selected files so that it represents the user's selection.
    auto& state = ensure_type_specific_state();
    if (state.selected_files && multiple && multiple_handling == MultipleHandling::Append) {
        for (size_t i = 0; i < files->length(); ++i)
            state.selected_files->add_file(*files->item(i));
    } else {
        state.selected_files = files;
    }

    update_file_input_shadow_tree();

    // 2. Fire an event named input at the input element, with the bubbles and composed attributes initialized to true.
    dispatch_event(create_event_for_element(*this, HTML::EventNames::input, { .bubbles = true, .composed = true }));

    // 3. Fire an event named change at the input element, with the bubbles attribute initialized to true.
    dispatch_event(create_event_for_element(*this, HTML::EventNames::change, { .bubbles = true }));
}

// NB: libweb_rust works out the value, see Rust/src/html/input_state.rs.
Utf16String HTMLInputElement::value() const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_input_value(this));
}

static RefPtr<CSS::StyleValue const> parse_a_css_color_value(Utf16View input);

bool HTMLInputElement::run_input_step(DOM::RustFFI::InputStep step, bool flag)
{
    switch (step) {
    case DOM::RustFFI::InputStep::ValueParsesAsAURL:
        return DOMURL::parse(m_text_control_core.value.utf16_view()).has_value();
    case DOM::RustFFI::InputStep::HasDateTimeFields:
        return !date_time_fields().is_empty();
    case DOM::RustFFI::InputStep::DateTimeFieldsDescribeBadInput:
        return date_time_fields_describe_bad_input();
    case DOM::RustFFI::InputStep::RelevantValueParsesAsACSSColor:
        return parse_a_css_color_value(relevant_value());
    case DOM::RustFFI::InputStep::CheckednessChanged:
        // The accessibility tree reports this state, with nothing else about the element changing.
        if (document().page().accessibility_interested())
            document().invalidate_cached_accessibility_data(*this);

        CSS::Invalidation::invalidate_style_after_checked_state_change(*this);

        // Checkedness decides value-missing validity: for a checkbox its own, and for a radio button
        // that of every member of its radio button group.
        CSS::Invalidation::invalidate_style_after_validity_change(*this);

        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::CheckednessOfNewElementChanged:
        // OPTIMIZATION: The element is new and not connected, so it has no style to invalidate and no box to paint.
        if (document().page().accessibility_interested())
            document().invalidate_cached_accessibility_data(*this);
        return false;
    case DOM::RustFFI::InputStep::IndeterminatenessChanged:
        CSS::Invalidation::invalidate_style_after_indeterminate_state_change(*this, flag);
        // The accessibility tree reports this state, with nothing else about the element changing.
        if (document().page().accessibility_interested())
            document().invalidate_cached_accessibility_data(*this);
        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::EmptySelectedFiles:
        if (auto* state = m_type_specific_state.ptr(); state && state->selected_files)
            state->selected_files = FileAPI::FileList::create();
        return false;
    case DOM::RustFFI::InputStep::ClearSelectedFiles:
        if (auto* state = m_type_specific_state.ptr())
            state->selected_files = nullptr;
        update_file_input_shadow_tree();
        return false;
    case DOM::RustFFI::InputStep::ShowValueSetByScript: {
        auto const& value = m_text_control_core.value;
        if (flag) {
            // AD-HOC: Changing the value may change which validity pseudo-classes match.
            CSS::Invalidation::invalidate_style_after_validity_change(*this);

            if (!value.is_empty())
                ensure_text_node();
            if (m_text_node) {
                m_text_node->set_data(value);
                update_text_input_decorations();
            }

            // NB: The relevant value is read from the text node — so, this has to come after the text node is updated.
            relevant_value_was_changed();

            if (selection_or_range_applies())
                set_the_selection_range(value.length_in_code_units(), value.length_in_code_units(), SelectionDirection::None, SelectionSource::ValueChange);

            update_shadow_tree();
        } else if (!date_time_fields().is_empty()) {
            // NB: Setting the value replaces what the user typed into the date and time fields, even when the value
            //     stays the same, as it does for fields that do not yet make a value.
            m_type_specific_state->date_time_fields_value = {};
            CSS::Invalidation::invalidate_style_after_validity_change(*this);
            update_shadow_tree();
        }
        return false;
    }
    case DOM::RustFFI::InputStep::ShowResetValue:
        if (!m_text_control_core.value.is_empty())
            ensure_text_node();
        if (m_text_node) {
            m_text_node->set_data(m_text_control_core.value);
            update_text_input_decorations();
        }

        // NB: The relevant value is read from the text node — so, this has to come after the text node is updated.
        if (flag)
            relevant_value_was_changed();

        // NB: Resetting the value also forgets what the user typed into the date and time fields.
        if (auto* state = m_type_specific_state.ptr())
            state->date_time_fields_value = {};
        update_shadow_tree();
        return false;
    case DOM::RustFFI::InputStep::UserInteractionDidChangeValue:
        user_interaction_did_change_input_value();
        return false;
    case DOM::RustFFI::InputStep::ForgetUndoHistory:
        if (auto history = document().editing_history_if_exists())
            history->forget_steps_for(*this);
        return false;
    case DOM::RustFFI::InputStep::UpdateTextInputDecorations:
        update_text_input_decorations();
        return false;
    case DOM::RustFFI::InputStep::EnsureTextNode:
        ensure_text_node();
        return false;
    }
    VERIFY_NOT_REACHED();
}

Utf16String HTMLInputElement::input_string(DOM::RustFFI::InputString string, Utf16String value)
{
    switch (string) {
    case DOM::RustFFI::InputString::UpdateColorWellControlColor:
        return update_a_color_well_control_color(value);
    case DOM::RustFFI::InputString::Filename:
        if (auto const* state = m_type_specific_state.ptr(); state && state->selected_files && state->selected_files->item(0))
            return Utf16String::formatted("C:\\fakepath\\{}", state->selected_files->item(0)->name());
        return {};
    }
    VERIFY_NOT_REACHED();
}

// NB: libweb_rust sets the value, see Rust/src/html/input_state.rs.
WebIDL::ExceptionOr<void> HTMLInputElement::set_value(Utf16View value)
{
    if (!DOM::RustFFI::rust_html_input_set_value(this, Utf16String::from_utf16(value).into_raw()))
        return WebIDL::InvalidStateError::create("Setting value of input type file to non-empty string"_utf16);
    return {};
}

void HTMLInputElement::clear_search_value()
{
    if (type_state() != TypeAttributeState::Search || !is_mutable() || m_text_control_core.value.is_empty())
        return;
    MUST(set_value({}));
    set_has_uncommitted_changes(true);
    dispatch_event(create_event_for_element(*this, EventNames::input, { .bubbles = true, .composed = true }));
}

void HTMLInputElement::commit_pending_changes()
{
    // The change event fires when the value is committed, if that makes sense for the control,
    // or else when the control loses focus
    switch (type_state()) {
    case TypeAttributeState::Email:
    case TypeAttributeState::Number:
    case TypeAttributeState::Password:
    case TypeAttributeState::Search:
    case TypeAttributeState::Telephone:
    case TypeAttributeState::Text:
    case TypeAttributeState::URL:
    case TypeAttributeState::Checkbox:
    case TypeAttributeState::RadioButton:
    case TypeAttributeState::Range:
    case TypeAttributeState::Color:
    case TypeAttributeState::FileUpload:
        if (!has_uncommitted_changes())
            return;
        break;

    default:
        break;
    }

    set_has_uncommitted_changes(false);

    auto change_event = create_event_for_element(*this, HTML::EventNames::change, { .bubbles = true });
    dispatch_event(change_event);
}

static GC::Ref<CSS::CSSStyleProperties> stepper_button_style_when_visible()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(R"~~~(
                display: flex;
                flex: 1;
                align-items: center;
                justify-content: center;
                padding: 0 2px;
                border: none;
                background: none;
                color: GrayText;
                line-height: 0;
                cursor: default;
            )~~~"sv);
    }
    return *style;
}

static GC::Ref<CSS::CSSStyleProperties> stepper_button_style_when_hidden()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(R"~~~(
                display: none;
            )~~~"sv);
    }
    return *style;
}

static GC::Ref<CSS::CSSStyleProperties> placeholder_style_when_visible()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text(R"~~~(
                display: block;
                width: 100%;
                min-height: 1lh;
                overflow: hidden;
                text-overflow: clip;
                white-space: nowrap;
                margin-inline-start: -100%;
                pointer-events: none;
                user-select: none;
            )~~~"sv);
    }
    return *style;
}

static GC::Ref<CSS::CSSStyleProperties> hidden_text_input_decoration_style()
{
    static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
    if (!style) {
        style = CSS::CSSStyleProperties::create({}, {});
        style->set_declarations_from_text("display: none;"sv);
    }
    return *style;
}

void HTMLInputElement::update_text_input_decorations()
{
    // Whether the placeholder shows is decided by the control's value, which no attribute carries,
    // so `:placeholder-shown` moves with it and the style engine has to be told.
    CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);

    if (auto* state = m_type_specific_state.ptr(); state && state->search_clear_button) {
        if (m_text_control_core.value.is_empty())
            set_own_inline_style(*state->search_clear_button, hidden_text_input_decoration_style());
        else
            state->search_clear_button->set_inline_style(nullptr);
    }

    auto* text_input_parts = m_text_input_parts.ptr();
    if (!text_input_parts || !text_input_parts->placeholder_element)
        return;
    if (this->placeholder_value().has_value())
        set_own_inline_style(*text_input_parts->placeholder_element, placeholder_style_when_visible());
    else
        set_own_inline_style(*text_input_parts->placeholder_element, hidden_text_input_decoration_style());
}

Utf16String HTMLInputElement::button_label() const
{
    auto label = get_attribute(HTML::AttributeNames::value);

    if (!label.has_value()) {
        if (type_state() == TypeAttributeState::ResetButton) {
            // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset)
            // If the element has a value attribute, the button's label must be the value of that attribute;
            // otherwise, it must be an implementation-defined string that means "Reset" or some such.
            label = "Reset"_utf16;
        } else if (type_state() == TypeAttributeState::SubmitButton) {
            // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit)
            // If the element has a value attribute, the button's label must be the value of that attribute;
            // otherwise, it must be an implementation-defined string that means "Submit" or some such.
            label = "Submit"_utf16;
        } else {
            // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button)
            // If the element has a value attribute, the button's label must be the value of that attribute;
            // otherwise, it must be the empty string.
            label = value();
        }
    }

    return label.release_value();
}

void HTMLInputElement::update_button_input_shadow_tree()
{
    if (m_text_node) {
        m_text_node->set_data(button_label());
        update_text_input_decorations();
    }
}

void HTMLInputElement::update_text_input_shadow_tree()
{
    update_text_input_decorations();
    update_date_time_fields();

    auto* state = m_type_specific_state.ptr();
    if (type_state() == TypeAttributeState::Number && state && state->up_button_element && state->down_button_element) {
        // The `textfield` appearance is used to hide the stepper buttons.
        if (auto style = computed_style(); style && style->appearance() == CSS::Appearance::Textfield) {
            set_own_inline_style(*state->up_button_element, stepper_button_style_when_hidden());
            set_own_inline_style(*state->down_button_element, stepper_button_style_when_hidden());
        } else {
            set_own_inline_style(*state->up_button_element, stepper_button_style_when_visible());
            set_own_inline_style(*state->down_button_element, stepper_button_style_when_visible());
        }
    }
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-maxlength
void HTMLInputElement::handle_maxlength_attribute()
{
    // The maxlength attribute, when it applies, is a form control maxlength attribute.
    if (m_text_node && has_type_fact(DOM::RustFFI::INPUT_FACT_MAXLENGTH_APPLIES)) {
        auto max_length = this->max_length();
        if (max_length >= 0) {
            m_text_node->set_max_length(max_length);
        } else {
            m_text_node->set_max_length({});
        }
    }
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-placeholder
Utf16String HTMLInputElement::placeholder() const
{
    auto maybe_placeholder = get_attribute(HTML::AttributeNames::placeholder);
    if (!maybe_placeholder.has_value())
        return {};
    auto placeholder = *maybe_placeholder;

    // The attribute, if specified, must have a value that contains no U+000A LINE FEED (LF) or U+000D CARRIAGE RETURN (CR) characters.
    Utf16StringBuilder builder;
    for (auto c : placeholder) {
        if (c != '\r' && c != '\n')
            builder.append_code_point(c);
    }
    return builder.to_string();
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-placeholder
Optional<Utf16String> HTMLInputElement::placeholder_value() const
{
    if (!relevant_value().is_empty())
        return {};
    if (!has_type_fact(DOM::RustFFI::INPUT_FACT_PLACEHOLDER_APPLIES))
        return {};
    if (!has_attribute(HTML::AttributeNames::placeholder))
        return {};
    return placeholder();
}

void HTMLInputElement::create_shadow_tree_if_needed()
{
    if (shadow_root())
        return;

    switch (type_state()) {
    case TypeAttributeState::Hidden:
    case TypeAttributeState::RadioButton:
    case TypeAttributeState::Checkbox:
        break;
    case TypeAttributeState::Button:
    case TypeAttributeState::SubmitButton:
    case TypeAttributeState::ResetButton:
        create_button_input_shadow_tree();
        break;
    case TypeAttributeState::ImageButton:
        if (image_button_renders_as_alt_text() && !image_button_alternative_text().is_empty())
            create_image_button_alt_text_shadow_tree();
        break;
    case TypeAttributeState::Color:
        create_color_input_shadow_tree();
        break;
    case TypeAttributeState::FileUpload:
        create_file_input_shadow_tree();
        break;
    case TypeAttributeState::Range:
        create_range_input_shadow_tree();
        break;
    // FIXME: This could be better factored. Everything except the above types becomes a text input.
    default:
        create_text_input_shadow_tree();
        break;
    }
}

void HTMLInputElement::update_shadow_tree()
{
    switch (type_state()) {
    case TypeAttributeState::Color:
        update_color_well_element();
        break;
    case TypeAttributeState::FileUpload:
        update_file_input_shadow_tree();
        break;
    case TypeAttributeState::Range:
        update_slider_shadow_tree_elements();
        break;
    case TypeAttributeState::Button:
    case TypeAttributeState::ResetButton:
    case TypeAttributeState::SubmitButton:
        update_button_input_shadow_tree();
        break;
    case TypeAttributeState::ImageButton:
        update_image_button_alt_text_shadow_tree();
        break;
    default:
        update_text_input_shadow_tree();
        break;
    }
}

void HTMLInputElement::create_button_input_shadow_tree()
{
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);
    auto text_container = MUST(DOM::create_element(document(), HTML::TagNames::span, Namespace::HTML));
    text_container->set_attribute_value(HTML::AttributeNames::style, "display: inline-block; pointer-events: none;"_utf16);

    m_text_node = DOM::Text::create(document(), button_label());
    MUST(text_container->append_child(*m_text_node));
    MUST(shadow_root->append_child(*text_container));
}

void HTMLInputElement::create_image_button_alt_text_shadow_tree()
{
    VERIFY(!shadow_root());

    auto shadow_root = DOM::ShadowRoot::create(document(), *this, DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    auto wrapper = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    // Keep the wrapper from introducing a block or a bidi isolate so the fallback behaves as
    // ordinary phrasing content.
    wrapper->set_attribute_value(HTML::AttributeNames::style, "display: inline; unicode-bidi: normal;"_utf16);
    auto& state = ensure_type_specific_state();
    state.image_button_alt_text_node = DOM::Text::create(document(), image_button_alternative_text());
    MUST(wrapper->append_child(*state.image_button_alt_text_node));
    MUST(shadow_root->append_child(*wrapper));
}

// https://html.spec.whatwg.org/multipage/rendering.html#images-3
// [...] a button whose content is the element's alternative text.
// INTEROP: Without an alt attribute, other engines fall back to the value attribute, most of them to the title attribute
//          before it, and then to a "Submit" label, so that an image button without an image still renders as a button.
Utf16String HTMLInputElement::image_button_alternative_text() const
{
    for (auto const& name : { HTML::AttributeNames::alt, HTML::AttributeNames::title, HTML::AttributeNames::value }) {
        if (auto value = attribute(name); value.has_value())
            return *value;
    }
    return "Submit"_utf16;
}

void HTMLInputElement::remove_image_button_alt_text_shadow_tree()
{
    auto* state = m_type_specific_state.ptr();
    if (!state || !state->image_button_alt_text_node)
        return;

    set_shadow_root(nullptr);
    state->image_button_alt_text_node = nullptr;
}

void HTMLInputElement::update_image_button_alt_text_shadow_tree()
{
    // Whether an image button renders as its alternative text decides which box it asks for.
    CSS::record_element_box_kind(*this);

    if (!shadow_root() && !installed_style_needs_shadow_tree())
        return;

    auto alt_text = image_button_alternative_text();
    if (type_state() != TypeAttributeState::ImageButton || !image_button_renders_as_alt_text() || alt_text.is_empty()) {
        remove_image_button_alt_text_shadow_tree();
        return;
    }

    auto* state = m_type_specific_state.ptr();
    if (!state || !state->image_button_alt_text_node) {
        create_image_button_alt_text_shadow_tree();
        return;
    }

    state->image_button_alt_text_node->set_data(alt_text);
}

void HTMLInputElement::create_text_input_shadow_tree()
{
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);
    auto& text_input_parts = ensure_text_input_parts();

    auto element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    {
        static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
        if (!style) {
            style = CSS::CSSStyleProperties::create({}, {});
            style->set_declarations_from_text(R"~~~(
                display: flex;
                height: 100%;
                align-items: center;
                white-space: pre;
                border: none;
                flex: 1;
                min-width: 0;
            )~~~"sv);
        }
        set_own_inline_style(*element, *style);
    }
    MUST(shadow_root->append_child(element));

    auto text_container = element;
    if (type_state() == TypeAttributeState::Number || has_date_picker()) {
        text_container = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        {
            static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
            if (!style) {
                style = CSS::CSSStyleProperties::create({}, {});
                style->set_declarations_from_text(uR"~~~(
                    display: flex;
                    align-items: center;
                    flex: 1;
                    min-width: 0;
                )~~~"sv);
            }
            set_own_inline_style(*text_container, *style);
        }
        MUST(element->append_child(*text_container));
    }

    if (auto* state = m_type_specific_state.ptr()) {
        state->date_time_fields_container = nullptr;
        state->date_time_fields.clear();
    }
    if (has_date_picker()) {
        // NB: Date and time inputs are edited one field at a time, so they have no editable text.
        text_input_parts.inner_text_element = nullptr;
        m_text_node = nullptr;
        auto& state = ensure_type_specific_state();
        state.date_time_fields_container = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        state.date_time_fields_container->set_attribute_value(HTML::AttributeNames::style, "flex: 1; min-width: 0; height: 1lh; overflow: hidden; white-space: pre;"_utf16);
        MUST(text_container->append_child(*state.date_time_fields_container));
        create_date_time_fields();
    }

    // https://drafts.csswg.org/css-ui-4/#input-rules
    if (!has_date_picker()) {
        text_input_parts.inner_text_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        {
            static auto& style = *new GC::Root<CSS::CSSStyleProperties>;
            if (!style) {
                style = CSS::CSSStyleProperties::create({}, {});
                style->set_declarations_from_text(R"~~~(
                width: 100%;
                min-height: 1lh;
                overflow: auto;
                scrollbar-width: none;
                text-overflow: clip;
                white-space: pre;
            )~~~"sv);
            }
            set_own_inline_style(*text_input_parts.inner_text_element, *style);
        }
        MUST(text_container->append_child(*text_input_parts.inner_text_element));

        // OPTIMIZATION: An input with no value shows no text, so it makes the text node only once it has a value to
        //               show or is focused, where the caret is painted in the node. Until then the box of the element
        //               above has the baselines of the empty line the node would make.
        m_text_node = nullptr;
        if (!m_text_control_core.value.is_empty() || document().focused_area().ptr() == this)
            ensure_text_node();
    }

    text_input_parts.placeholder_element = nullptr;
    text_input_parts.placeholder_text_node = nullptr;
    create_placeholder_element_if_needed();

    if (type_state() == TypeAttributeState::Search) {
        auto& state = ensure_type_specific_state();
        state.search_clear_button = MUST(DOM::create_element(document(), TagNames::button, Namespace::HTML));
        state.search_clear_button->set_attribute_value(AttributeNames::type, "button"_utf16);
        state.search_clear_button->set_attribute_value(ARIA::AttributeNames::aria_label, "Clear search"_utf16);
        MUST(state.search_clear_button->set_text_content(u"\N{MULTIPLICATION SIGN}"_utf16));
        MUST(element->append_child(*state.search_clear_button));
        state.search_clear_button->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::WebkitSearchCancelButton);
    }
    if (type_state() == TypeAttributeState::Number) {
        // NB: The buttons start out with the style they have when shown, so that the style application that follows
        //     only rewrites their declarations when appearance hides them.

        auto stepper_container = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        stepper_container->set_attribute_value(HTML::AttributeNames::style, "display: flex; flex-direction: column; align-self: stretch;"_utf16);
        MUST(element->append_child(stepper_container));

        auto& state = ensure_type_specific_state();

        // Up button
        state.up_button_element = MUST(DOM::create_element(document(), HTML::TagNames::button, Namespace::HTML));
        set_own_inline_style(*state.up_button_element, stepper_button_style_when_visible());

        auto up_button_svg = MUST(DOM::create_element(document(), SVG::TagNames::svg, Namespace::SVG));
        up_button_svg->set_attribute_value(HTML::AttributeNames::style, "width: 0.7em; height: 0.5em;"_utf16);
        up_button_svg->set_attribute_value(SVG::AttributeNames::xmlns, Namespace::SVG.to_utf16_string());
        up_button_svg->set_attribute_value(SVG::AttributeNames::viewBox, "5 7 14 10"_utf16);
        MUST(state.up_button_element->append_child(up_button_svg));

        auto up_button_svg_path = MUST(DOM::create_element(document(), SVG::TagNames::path, Namespace::SVG));
        up_button_svg_path->set_attribute_value(SVG::AttributeNames::fill, "currentColor"_utf16);
        up_button_svg_path->set_attribute_value(SVG::AttributeNames::d, "M7.41,15.41L12,10.83L16.59,15.41L18,14L12,8L6,14L7.41,15.41Z"_utf16);
        MUST(up_button_svg->append_child(up_button_svg_path));

        MUST(stepper_container->append_child(*state.up_button_element));

        auto& settings_object = HTML::relevant_settings_object(*this);
        auto mouseup_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            self.commit_pending_changes();
        }));
        DOM::EventTarget::AddEventListenerOptions mouseup_listener_options;
        mouseup_listener_options.once = true;

        auto step_up_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            self.step_for_user_interaction(StepDirection::Up, CommitChange::No);
        }));
        state.up_button_element->add_event_listener(UIEvents::EventNames::mousedown, DOM::IDLEventListener::create(step_up_callback), {});
        state.up_button_element->add_event_listener(UIEvents::EventNames::mouseup, DOM::IDLEventListener::create(mouseup_callback), {});

        // Down button
        state.down_button_element = MUST(DOM::create_element(document(), HTML::TagNames::button, Namespace::HTML));
        set_own_inline_style(*state.down_button_element, stepper_button_style_when_visible());

        auto down_button_svg = MUST(DOM::create_element(document(), SVG::TagNames::svg, Namespace::SVG));
        down_button_svg->set_attribute_value(HTML::AttributeNames::style, "width: 0.7em; height: 0.5em;"_utf16);
        down_button_svg->set_attribute_value(SVG::AttributeNames::xmlns, Namespace::SVG.to_utf16_string());
        down_button_svg->set_attribute_value(SVG::AttributeNames::viewBox, "5 7 14 10"_utf16);
        MUST(state.down_button_element->append_child(down_button_svg));

        auto down_button_svg_path = MUST(DOM::create_element(document(), SVG::TagNames::path, Namespace::SVG));
        down_button_svg_path->set_attribute_value(SVG::AttributeNames::fill, "currentColor"_utf16);
        down_button_svg_path->set_attribute_value(SVG::AttributeNames::d, "M7.41,8.58L12,13.17L16.59,8.58L18,10L12,16L6,10L7.41,8.58Z"_utf16);
        MUST(down_button_svg->append_child(down_button_svg_path));

        MUST(stepper_container->append_child(*state.down_button_element));

        auto step_down_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            self.step_for_user_interaction(StepDirection::Down, CommitChange::No);
        }));
        state.down_button_element->add_event_listener(UIEvents::EventNames::mousedown, DOM::IDLEventListener::create(step_down_callback), {});
        state.down_button_element->add_event_listener(UIEvents::EventNames::mouseup, DOM::IDLEventListener::create(mouseup_callback), {});
    }

    if (has_date_picker()) {
        // NB: The picker indicator opens the picker, as the field itself is for typing a value.
        auto picker_indicator = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        picker_indicator->set_attribute_value(HTML::AttributeNames::style, "display: flex; align-items: center; padding-inline-start: 4px; opacity: 0.7; cursor: default;"_utf16);
        MUST(element->append_child(picker_indicator));

        auto icon = MUST(DOM::create_element(document(), SVG::TagNames::svg, Namespace::SVG));
        icon->set_attribute_value(HTML::AttributeNames::style, "width: 1em; height: 1em;"_utf16);
        icon->set_attribute_value(SVG::AttributeNames::xmlns, Namespace::SVG.to_utf16_string());
        icon->set_attribute_value(SVG::AttributeNames::viewBox, "0 0 24 24"_utf16);
        MUST(picker_indicator->append_child(icon));

        auto icon_path = MUST(DOM::create_element(document(), SVG::TagNames::path, Namespace::SVG));
        icon_path->set_attribute_value(SVG::AttributeNames::fill, "currentColor"_utf16);
        if (type_state() == TypeAttributeState::Time)
            icon_path->set_attribute_value(SVG::AttributeNames::d, "M12,2A10,10 0 1,0 22,12A10,10 0 0,0 12,2M12,20A8,8 0 1,1 20,12A8,8 0 0,1 12,20M12.5,7H11V13L16.2,16.2L17,14.9L12.5,12.2V7Z"_utf16);
        else
            icon_path->set_attribute_value(SVG::AttributeNames::d, "M19,4H18V2H16V4H8V2H6V4H5A2,2 0 0,0 3,6V20A2,2 0 0,0 5,22H19A2,2 0 0,0 21,20V6A2,2 0 0,0 19,4M19,20H5V10H19V20M19,8H5V6H19V8M7,12H12V17H7V12Z"_utf16);
        MUST(icon->append_child(icon_path));

        auto open_picker_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*this), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            self.show_the_picker_if_applicable();
        }));
        picker_indicator->add_event_listener(UIEvents::EventNames::click, DOM::IDLEventListener::create(open_picker_callback), {});
    }

    update_text_input_shadow_tree();
}

// OPTIMIZATION: Most text inputs have no placeholder attribute, so the element that shows the placeholder and its text
//               node are made only once the attribute is there. They are kept, hidden, when the attribute goes away.
void HTMLInputElement::create_placeholder_element_if_needed()
{
    auto* text_input_parts = m_text_input_parts.ptr();
    if (!text_input_parts || text_input_parts->placeholder_element || !has_attribute(HTML::AttributeNames::placeholder))
        return;

    // NB: The placeholder comes right after the editable text, or after the date and time fields for the types that
    //     have them.
    GC::Ptr<DOM::Node> preceding_node = text_input_parts->inner_text_element;
    if (auto* state = m_type_specific_state.ptr(); state && state->date_time_fields_container)
        preceding_node = state->date_time_fields_container;

    // NB: A type change drops the shadow tree but not the pointers to its parts, so a part that is not in the shadow
    //     tree of the element belongs to a shadow tree that is gone.
    if (!preceding_node || &preceding_node->root() != shadow_root().ptr())
        return;

    text_input_parts->placeholder_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(preceding_node->parent()->pre_insert(*text_input_parts->placeholder_element, preceding_node->next_sibling()));
    text_input_parts->placeholder_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::Placeholder);

    text_input_parts->placeholder_text_node = DOM::Text::create(document(), placeholder());
    MUST(text_input_parts->placeholder_element->append_child(*text_input_parts->placeholder_text_node));
}

void HTMLInputElement::create_color_input_shadow_tree()
{
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    auto color = value_sanitization_algorithm(m_text_control_core.value);

    // NB: The default stylesheet styles the wrapper and the swatch through their pseudo-elements, so that author styles
    //     can override it.
    auto swatch_wrapper = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    MUST(shadow_root->append_child(swatch_wrapper));
    swatch_wrapper->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::WebkitColorSwatchWrapper);

    auto& state = ensure_type_specific_state();
    state.color_well_element = DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    MUST(state.color_well_element->style()->set_property(CSS::PropertyID::BackgroundColor, color.utf16_view()));
    MUST(swatch_wrapper->append_child(*state.color_well_element));
    state.color_well_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::ColorSwatch);
}

void HTMLInputElement::update_color_well_element()
{
    auto* state = m_type_specific_state.ptr();
    if (!state || !state->color_well_element)
        return;

    MUST(state->color_well_element->style()->set_property(CSS::PropertyID::BackgroundColor, m_text_control_core.value.utf16_view()));
}

void HTMLInputElement::create_file_input_shadow_tree()
{
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    auto& state = ensure_type_specific_state();
    state.file_button = DOM::create_element(document(), HTML::TagNames::button, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    MUST(shadow_root->append_child(*state.file_button));
    state.file_button->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::FileSelectorButton);

    state.file_label = DOM::create_element(document(), HTML::TagNames::label, Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    state.file_label->set_attribute_value(HTML::AttributeNames::style, "padding-left: 4px;"_utf16);

    auto on_button_click_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*this), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
        self.show_the_picker_if_applicable();
    }));
    state.file_button->add_event_listener(UIEvents::EventNames::click, DOM::IDLEventListener::create(on_button_click_callback), {});

    update_file_input_shadow_tree();

    MUST(shadow_root->append_child(*state.file_label));
}

// NB: A file name can hold line breaks, which would start new lines in the label that shows it on one line. The label
//     shows one space for each, or for a CR LF pair, while the file keeps its name.
static Utf16String file_name_for_label(Utf16String const& name)
{
    static constexpr Array<u32, 7> line_breaks { '\n', '\v', '\f', '\r', 0x85, 0x2028, 0x2029 };
    auto view = name.utf16_view();
    if (!view.contains_any_of(line_breaks))
        return name;

    Utf16StringBuilder builder(view.length_in_code_units());
    u32 previous_code_point = 0;
    for (auto code_point : view) {
        if (code_point == '\n' && previous_code_point == '\r') {
            previous_code_point = code_point;
            continue;
        }
        builder.append_code_point(line_breaks.contains_slow(code_point) ? ' ' : code_point);
        previous_code_point = code_point;
    }
    return builder.to_string();
}

void HTMLInputElement::update_file_input_shadow_tree()
{
    auto* state = m_type_specific_state.ptr();
    if (!state || !state->file_button || !state->file_label)
        return;

    auto files_label = has_attribute(HTML::AttributeNames::multiple) ? "files"sv : "file"sv;
    state->file_button->string_replace_all(Utf16String::formatted("Select {}...", files_label));

    if (state->selected_files && state->selected_files->length() > 0) {
        if (state->selected_files->length() == 1)
            state->file_label->string_replace_all(file_name_for_label(state->selected_files->item(0)->name()));
        else
            state->file_label->string_replace_all(Utf16String::formatted("{} files selected.", state->selected_files->length()));
    } else {
        state->file_label->string_replace_all(Utf16String::formatted("No {} selected.", files_label));
    }

    CSS::record_element_replaced_content_input(*this);
}

static Optional<double> slider_fraction_at_position(DOM::Element& track, DOM::Element& thumb, CSSPixelPoint viewport_position)
{
    Layout::ForcedReadScope read { track.document() };
    track.document().update_layout_if_needed_for_node(track, DOM::UpdateLayoutReason::ElementGetClientRects);
    auto* track_node = track.layout_node(read);
    auto* thumb_node = thumb.layout_node(read);
    if (!track_node || !Painting::has_committed_box(*track_node))
        return {};

    auto offset = Painting::mouse_event_offset(*track_node, viewport_position);
    auto writing_mode = track_node->writing_mode();
    bool horizontal = writing_mode == CSS::WritingMode::HorizontalTb;
    auto track_length = horizontal ? Painting::content_width(*track_node) : Painting::content_height(*track_node);
    CSSPixels thumb_length;
    if (thumb_node && Painting::has_committed_box(*thumb_node)) {
        auto thumb_rect = Painting::absolute_border_box_rect(*thumb_node);
        thumb_length = horizontal ? thumb_rect.width() : thumb_rect.height();
    }
    auto travel = track_length - thumb_length;
    if (travel <= 0)
        return {};
    double pointer = (horizontal ? offset.x() : offset.y()).to_double();
    double fraction = clamp((pointer - thumb_length.to_double() / 2) / travel.to_double(), 0.0, 1.0);
    if ((track_node->direction() == CSS::Direction::Rtl) != (writing_mode == CSS::WritingMode::SidewaysLr))
        return 1 - fraction;
    return fraction;
}

void HTMLInputElement::create_range_input_shadow_tree()
{
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    set_shadow_root(shadow_root);

    // NB: Center the track inside an internal flex container so author styles on
    //     the input's display property do not affect its alignment.
    auto slider_container = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(slider_container->style()->set_property(CSS::PropertyID::Display, "flex"_utf16));
    MUST(slider_container->style()->set_property(CSS::PropertyID::AlignItems, "center"_utf16));
    MUST(slider_container->style()->set_property(CSS::PropertyID::Width, "100%"_utf16));
    MUST(slider_container->style()->set_property(CSS::PropertyID::Height, "100%"_utf16));
    MUST(shadow_root->append_child(*slider_container));

    auto& state = ensure_type_specific_state();
    state.slider_runnable_track = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(slider_container->append_child(*state.slider_runnable_track));
    state.slider_runnable_track->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderTrack);

    state.slider_progress_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(state.slider_runnable_track->append_child(*state.slider_progress_element));
    state.slider_progress_element->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderFill);

    // Keep the thumb's positioning grid inside the track so pages can style the track's display.
    state.slider_thumb_container = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    state.slider_thumb_container->set_attribute_value(HTML::AttributeNames::style, "display: grid; grid-template-rows: minmax(0, 1fr); inline-size: 100%; block-size: 100%; align-items: inherit;"_utf16);
    MUST(state.slider_runnable_track->append_child(*state.slider_thumb_container));

    state.slider_thumb = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
    MUST(state.slider_thumb_container->append_child(*state.slider_thumb));
    state.slider_thumb->set_associated_shadow_host_pseudo_element(CSS::PseudoElement::SliderThumb);

    state.slider_ticks_element = nullptr;
    state.slider_tick_positions.clear();
    update_slider_shadow_tree_elements();
}

void HTMLInputElement::step_for_range_key(bool is_down, i32 n)
{
    auto outcome = DOM::RustFFI::rust_html_input_step_up_or_down(this, is_down, n, false);
    VERIFY(outcome != DOM::RustFFI::StepOutcome::Threw);
}

bool HTMLInputElement::handle_range_key(UIEvents::KeyCode key, u32 modifiers)
{
    if (type_state() != TypeAttributeState::Range || !is_mutable() || !allowed_value_step().has_value())
        return false;
    if (modifiers & (UIEvents::Mod_Alt | UIEvents::Mod_Ctrl | UIEvents::Mod_Super))
        return false;

    auto value_before_key = value();
    switch (key) {
    case UIEvents::KeyCode::Key_Left:
    case UIEvents::KeyCode::Key_Down:
        step_for_range_key(true, 1);
        break;
    case UIEvents::KeyCode::Key_PageDown:
        step_for_range_key(true, 10);
        break;
    case UIEvents::KeyCode::Key_Right:
    case UIEvents::KeyCode::Key_Up:
        step_for_range_key(false, 1);
        break;
    case UIEvents::KeyCode::Key_PageUp:
        step_for_range_key(false, 10);
        break;
    default:
        return false;
    }

    if (value() != value_before_key)
        slider_value_did_change(CommitChange::Yes);
    return true;
}

bool HTMLInputElement::handle_radio_button_key(UIEvents::KeyCode key, u32 modifiers)
{
    if (type_state() != TypeAttributeState::RadioButton)
        return false;
    if (modifiers & (UIEvents::Mod_Alt | UIEvents::Mod_Ctrl | UIEvents::Mod_Super))
        return false;

    bool forward;
    switch (key) {
    case UIEvents::KeyCode::Key_Down:
        forward = true;
        break;
    case UIEvents::KeyCode::Key_Up:
        forward = false;
        break;
    case UIEvents::KeyCode::Key_Right:
    case UIEvents::KeyCode::Key_Left:
        forward = (key == UIEvents::KeyCode::Key_Right) == (directionality() == Directionality::Ltr);
        break;
    default:
        return false;
    }

    auto* neighbor = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_radio_button_group_neighbor(this, forward));
    if (!neighbor)
        return false;
    GC::Ref<HTMLInputElement> neighbor_input = as<HTMLInputElement>(*neighbor);
    DOM::RustFFI::rust_html_run_focusing_steps(neighbor_input.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Key, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    // NB: A focus event listener can have changed the input's type, and then the click mustn't activate it.
    if (neighbor_input->type_state() == TypeAttributeState::RadioButton)
        HTMLElement::fire_a_synthetic_pointer_event(EventNames::click, neighbor_input, NotTrusted::No, modifiers);
    return true;
}

void HTMLInputElement::set_slider_value_from_position(CSSPixelPoint viewport_position)
{
    auto const* state = m_type_specific_state.ptr();
    if (type_state() != TypeAttributeState::Range || !state || !state->slider_runnable_track || !state->slider_thumb)
        return;
    auto fraction = slider_fraction_at_position(*state->slider_runnable_track, *state->slider_thumb, viewport_position);
    if (!fraction.has_value())
        return;
    double minimum = *min();
    double maximum = *max();
    if (minimum > maximum)
        return;
    // NB: Weight the bounds rather than scale maximum - minimum, which overflows for bounds near the double limits.
    set_slider_value_from_user(minimum * (1 - *fraction) + maximum * *fraction, CommitChange::No);
}

void HTMLInputElement::set_slider_value_from_user(double number, CommitChange commit)
{
    if (type_state() != TypeAttributeState::Range || !is_mutable() || !isfinite(number))
        return;
    auto previous_value = value();
    MUST(set_value(convert_number_to_string(number)));
    if (value() != previous_value)
        slider_value_did_change(commit);
}

void HTMLInputElement::slider_value_did_change(CommitChange commit)
{
    user_interaction_did_change_input_value();
    if (commit == CommitChange::Yes)
        commit_slider_change();
}

void HTMLInputElement::finish_slider_drag(Utf16String const& value_before_edit)
{
    if (value() == value_before_edit)
        set_has_uncommitted_changes(false);
    commit_slider_change();
}

void HTMLInputElement::commit_slider_change()
{
    if (type_state() != TypeAttributeState::Range || !has_uncommitted_changes())
        return;
    set_user_validity(true);
    commit_pending_changes();
}

void HTMLInputElement::user_interaction_did_change_input_value(Utf16FlyString const& input_type, Optional<Utf16String> const& data)
{
    if (type_state() == TypeAttributeState::Range)
        set_has_uncommitted_changes(true);

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // For input elements without a defined input activation behavior, but to which these events apply,
    // Although HTML specifies queuing this event, Blink, WebKit, and Gecko dispatch it
    // synchronously. Controlled form controls rely on observing each edit before rendering
    // can restore an older value.
    UIEvents::InputEventOptions input_event_init;
    input_event_init.input_type = input_type;
    input_event_init.data = data;
    // https://w3c.github.io/uievents/#dom-inputevent-iscomposing
    input_event_init.is_composing = document().is_input_method_composing();
    auto input_event = UIEvents::create_input_event_from_platform_event(HTML::EventNames::input, input_event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)));
    dispatch_event(*input_event);
    // and any time the user commits the change, the user agent must queue an element task on the user interaction task source given the input
    // element to set its user validity to true and fire an event named change at the input element, with the bubbles attribute initialized to true.
    // NOTE: This is done manually as needed
}

void HTMLInputElement::update_slider_shadow_tree_elements()
{
    double value = convert_string_to_number(value_sanitization_algorithm(m_text_control_core.value)).value_or(0);
    double minimum = *min();
    double maximum = *max();
    double position = maximum > minimum ? (value - minimum) / (maximum - minimum) * 100 : 0;

    // NB: The thumb travels between the ends of the track without overhanging them, and the fill reaches its center.
    //     The fill assumes the 16px thumb width from the UA style sheet.
    static constexpr double thumb_width = 16;
    auto thumb_offset = thumb_width * position / 100;

    // NB: Only the native slider rounds its track and shows how far the value is along it; a slider with
    //     `appearance: none` leaves both for the author to style.
    auto style = computed_style();
    bool const is_native = !style || style->appearance() != CSS::Appearance::None;

    auto* state = m_type_specific_state.ptr();
    if (state && state->slider_runnable_track) {
        // The thumb occupies the middle column. The two outer columns share its travel along the inline axis.
        auto columns = Utf16String::formatted("minmax(0, {}fr) auto minmax(0, {}fr)", position, 100 - position);
        MUST(state->slider_thumb_container->style()->set_property(CSS::PropertyID::GridTemplateColumns, columns.utf16_view()));
        MUST(state->slider_runnable_track->style()->set_property(CSS::PropertyID::BorderRadius, is_native ? u"2px"sv : u"0"sv));
        // NB: A slider with `appearance: none` draws no band for its track, and its track wraps the thumb, so that a
        //     thumb of any size sits in the middle of the slider. An author who sizes the track positions the thumb
        //     on it themselves.
        MUST(state->slider_runnable_track->style()->set_property(CSS::PropertyID::AlignItems, is_native ? u"center"sv : u"start"sv));
        if (is_native) {
            (void)MUST(state->slider_runnable_track->style()->remove_property(CSS::PropertyID::BlockSize));
            (void)MUST(state->slider_runnable_track->style()->remove_property(CSS::PropertyID::BackgroundColor));
        } else {
            MUST(state->slider_runnable_track->style()->set_property(CSS::PropertyID::BlockSize, "auto"_utf16));
            MUST(state->slider_runnable_track->style()->set_property(CSS::PropertyID::BackgroundColor, "transparent"_utf16));
        }
    }

    if (state && state->slider_progress_element) {
        auto inline_size = Utf16String::formatted("calc({}% + {}px)", position, thumb_width / 2 - thumb_offset);
        MUST(state->slider_progress_element->style()->set_property(CSS::PropertyID::InlineSize, inline_size.utf16_view()));
        auto fill_color = is_native ? (enabled() ? u"AccentColor"sv : u"GrayText"sv) : u"transparent"sv;
        MUST(state->slider_progress_element->style()->set_property(CSS::PropertyID::BackgroundColor, fill_color));
    }

    update_slider_ticks();
}

// NB: A native slider marks the values its suggestions source element suggests with ticks below its track, at the
//     positions the center of its thumb takes for them.
void HTMLInputElement::update_slider_ticks()
{
    auto* state = m_type_specific_state.ptr();
    if (!state || !state->slider_runnable_track)
        return;

    Vector<double> positions;
    auto style = computed_style();
    bool const is_native = !style || style->appearance() != CSS::Appearance::None;
    if (is_native && has_attribute(HTML::AttributeNames::list)) {
        if (auto data_list = list()) {
            double minimum = *min();
            double maximum = *max();
            data_list->for_each_in_subtree_of_type<HTMLOptionElement>([&](HTMLOptionElement const& option) {
                if (option_is_disabled(option))
                    return TraversalDecision::Continue;
                auto value = convert_string_to_number(option_value(option));
                if (value.has_value() && *value >= minimum && *value <= maximum && maximum > minimum)
                    positions.append((*value - minimum) / (maximum - minimum) * 100);
                return TraversalDecision::Continue;
            });
        }
    }

    if (positions == state->slider_tick_positions)
        return;
    state->slider_tick_positions = move(positions);

    if (state->slider_tick_positions.is_empty()) {
        if (state->slider_ticks_element)
            state->slider_ticks_element->remove();
        state->slider_ticks_element = nullptr;
        return;
    }
    if (!state->slider_ticks_element) {
        state->slider_ticks_element = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        state->slider_ticks_element->set_attribute_value(HTML::AttributeNames::style, "position: absolute; inset-inline: 0; inset-block-start: calc(100% + 2px); block-size: 4px; pointer-events: none;"_utf16);
        // NB: The ticks go before the thumb in tree order, so the thumb paints over them.
        state->slider_runnable_track->insert_before(*state->slider_ticks_element, state->slider_thumb_container);
    }

    static constexpr double thumb_width = 16;
    state->slider_ticks_element->replace_all(nullptr);
    for (auto position : state->slider_tick_positions) {
        auto tick = MUST(DOM::create_element(document(), HTML::TagNames::div, Namespace::HTML));
        tick->set_attribute_value(HTML::AttributeNames::style, Utf16String::formatted("position: absolute; inset-inline-start: calc({}% + {}px); inline-size: 1px; block-size: 100%; background-color: color-mix(in srgb, CanvasText 40%, transparent);", position, thumb_width / 2 - thumb_width * position / 100 - 0.5));
        MUST(state->slider_ticks_element->append_child(tick));
    }
}

void HTMLInputElement::suggestions_source_element_did_change()
{
    if (type_state() == TypeAttributeState::Range)
        update_slider_ticks();
}

void HTMLInputElement::did_receive_focus()
{
    web_authentication_field_received_focus(document().last_focus_trigger());

    if (!date_time_fields().is_empty()) {
        // NB: Focus starts at the first field, unless a click picked the field it lands on.
        if (document().last_focus_trigger() != FocusTrigger::Click)
            m_type_specific_state->active_date_time_field = 0;
        m_type_specific_state->date_time_field_typed_digits = 0;
        update_date_time_field_elements();
    }

    // NB: The caret of a focused input is painted in its text node, which an input with no value has not made yet.
    if (!ensure_text_node())
        return;
    m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto* text_input_parts = m_text_input_parts.ptr(); text_input_parts && text_input_parts->placeholder_text_node)
        text_input_parts->placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (has_selectable_text()) {
        if (document().last_focus_trigger() == FocusTrigger::Key)
            set_the_selection_range(0, NumericLimits<WebIDL::UnsignedLong>::max());
        else
            document().get_selection()->remove_all_ranges();
    }
}

void HTMLInputElement::did_lose_focus()
{
    reveal_cursor_if_pending();

    if (!date_time_fields().is_empty()) {
        m_type_specific_state->date_time_field_typed_digits = 0;
        update_date_time_field_elements();
    }

    if (m_text_node)
        m_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto* text_input_parts = m_text_input_parts.ptr(); text_input_parts && text_input_parts->placeholder_text_node)
        text_input_parts->placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    // NB: Removal discards pending changes, as does switching to a type to which change does not apply.
    if (!is_connected() || !change_event_applies()) {
        set_has_uncommitted_changes(false);
        return;
    }
    if (has_uncommitted_changes())
        commit_pending_changes();
}

// NB: own_attribute_change_step_names lists every name this acts on.
void HTMLInputElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    // OPTIMIZATION: The attribute change steps of HTMLElement and DOM::Element act on none of the type, checked and
    //               value attributes, which change the most on an input element, so those leave them out.
    if (namespace_.has_value() || !name.is_one_of(HTML::AttributeNames::type, HTML::AttributeNames::checked, HTML::AttributeNames::value))
        Base::attribute_changed(name, old_value, value, namespace_);
    if (namespace_.has_value())
        return;

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
    // 1. If localName is not attr or namespace is not null, then return.
    // 2. Set element's explicitly set attr-element to null.
    if (name == HTML::AttributeNames::popovertarget)
        DOM::RustFFI::rust_html_clear_explicitly_set_attr_element(this, DOM::RustFFI::ReflectedElementAttribute::PopoverTarget);

    // OPTIMIZATION: While the fragment parser appends the attributes of an element it made, the steps for the checked
    //               and value attributes are left to the reset algorithm that it runs right after, which sets the
    //               checkedness and the value from those attributes once more, see
    //               run_attribute_change_steps_left_to_reset().
    if (parser_is_appending_attributes() && (name == HTML::AttributeNames::checked || name == HTML::AttributeNames::value))
        return;

    // NB: Set by the branches below for the attributes that can change whether the element satisfies its constraints.
    bool may_change_validity = false;

    if (name == HTML::AttributeNames::checked) {
        checked_attribute_changed(value.has_value());
    } else if (name == HTML::AttributeNames::type) {
        may_change_validity = true;
        auto new_type_attribute_state = parse_type_attribute(value.has_value() ? value->utf16_view() : u""sv);
        // NB: The type change steps read the value and the checkedness, so the steps that were left to the reset
        //     algorithm run first for the attributes appended so far, as they would have when those were appended.
        if (parser_is_appending_attributes() && new_type_attribute_state != type_state())
            run_attribute_change_steps_left_to_reset();
        type_attribute_changed(type_state(), new_type_attribute_state);

        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):the-input-element-4
        // the input element's type attribute is changed back to the Image Button state, and the src attribute is present,
        // and its value has changed since the last time the type attribute was in the Image Button state
        if (type_state() == TypeAttributeState::ImageButton) {
            if (auto src = attribute(AttributeNames::src); src.has_value()) {
                if (*src != (m_type_specific_state ? m_type_specific_state->last_src_value : Utf16String {}))
                    handle_src_attribute(*src).release_value_but_fixme_should_propagate_errors();
            }
        }

    } else if (name == HTML::AttributeNames::value) {
        may_change_validity = true;
        value_attribute_changed(value);
        if (type_state() == TypeAttributeState::ImageButton)
            update_image_button_alt_text_shadow_tree();
    } else if (name == HTML::AttributeNames::list) {
        suggestions_source_element_did_change();
    } else if (name == HTML::AttributeNames::alpha || name == HTML::AttributeNames::colorspace) {
        // https://html.spec.whatwg.org/multipage/input.html#color-state-(type=color)
        // Whenever the element's alpha or colorspace attributes are changed, the user agent must run update a color
        // well control color given the element.
        if (type_state() == TypeAttributeState::Color) {
            auto old_value = move(m_text_control_core.value);
            m_text_control_core.value = update_a_color_well_control_color(old_value);
            if (m_text_control_core.value != old_value) {
                relevant_value_was_changed();
                update_color_well_element();
            }
        }
    } else if (name == HTML::AttributeNames::placeholder) {
        if (auto* text_input_parts = m_text_input_parts.ptr(); text_input_parts && text_input_parts->placeholder_text_node) {
            text_input_parts->placeholder_text_node->set_data(placeholder());
            update_text_input_decorations();
        } else {
            create_placeholder_element_if_needed();
            if (placeholder_element())
                update_text_input_decorations();
        }
    } else if (name == HTML::AttributeNames::src) {
        handle_src_attribute(value.has_value() ? value->utf16_view() : u""sv).release_value_but_fixme_should_propagate_errors();
    } else if (name == HTML::AttributeNames::alt || name == HTML::AttributeNames::title) {
        if (type_state() == TypeAttributeState::ImageButton)
            update_image_button_alt_text_shadow_tree();
    } else if (name == HTML::AttributeNames::maxlength) {
        may_change_validity = true;
        handle_maxlength_attribute();
    } else if (name == HTML::AttributeNames::multiple) {
        may_change_validity = true;
        if (type_state() == TypeAttributeState::Email && old_value.has_value() != value.has_value()) {
            m_text_control_core.value = sanitize_value(*this, move(m_text_control_core.value));
        }
        update_shadow_tree();
    } else if (name == HTML::AttributeNames::min || name == HTML::AttributeNames::max || name == HTML::AttributeNames::step) {
        may_change_validity = true;
        if (type_state() == TypeAttributeState::Number && old_value != value)
            set_needs_layout_update(DOM::SetNeedsLayoutReason::DefaultPreferredSizeAttributeChange);
        if (type_state() == TypeAttributeState::Range) {
            m_text_control_core.value = sanitize_value(*this, move(m_text_control_core.value));
            update_shadow_tree();
        }
        if (name == HTML::AttributeNames::step)
            update_date_time_fields_for_step();
    } else if (name == HTML::AttributeNames::size) {
        // size feeds the element's default preferred width, which reaches layout only
        // through the replaced-content facts; nothing else schedules a relayout.
        if (old_value != value)
            set_needs_layout_update(DOM::SetNeedsLayoutReason::DefaultPreferredSizeAttributeChange);
    } else if (name == HTML::AttributeNames::name) {
        update_radio_button_group_registration();
    } else if (name == HTML::AttributeNames::required) {
        may_change_validity = true;
        if (m_radio_button_group_membership.scope && old_value.has_value() != value.has_value())
            DOM::RustFFI::rust_html_input_radio_button_required_state_changed(this);
    } else if (name == HTML::AttributeNames::pattern || name == HTML::AttributeNames::minlength) {
        may_change_validity = true;
    }

    // AD-HOC: A change to the type, value, required, pattern, min, max, step, maxlength, minlength or multiple
    //         attribute can change whether the element satisfies its constraints, and therefore which validity
    //         pseudo-classes match. Re-setting an attribute to its current value cannot change validity, so skip the
    //         invalidation in that case.
    // OPTIMIZATION: The branches above already told these attributes apart, which spares comparing the name again.
    if (may_change_validity && old_value != value)
        CSS::Invalidation::invalidate_style_after_validity_change(*this);
}

void HTMLInputElement::checked_attribute_changed(bool has_checked_attribute)
{
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-input-checked-dirty-2
    // When the checked content attribute is added, if the control does not have dirty checkedness, the user agent must set the checkedness of the element to true;
    // when the checked content attribute is removed, if the control does not have dirty checkedness, the user agent must set the checkedness of the element to false.
    if (!has_text_control_flag(DOM::RustFFI::INPUT_DIRTY_CHECKEDNESS)) {
        set_checked(has_checked_attribute);
        // set_checked() sets the dirty checkedness flag. We reset it here since it shouldn't be set when updating the attribute value
        set_text_control_flag(DOM::RustFFI::INPUT_DIRTY_CHECKEDNESS, false);
    }
}

void HTMLInputElement::value_attribute_changed(Optional<Utf16String> const& value)
{
    if (has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE))
        return;

    auto old_value = move(m_text_control_core.value);
    set_value_was_last_changed_by_user_edit(false);

    if (value.has_value())
        m_text_control_core.value = sanitize_value(*this, *value);
    else
        m_text_control_core.value = {};

    if (!m_text_control_core.value.is_empty())
        ensure_text_node();
    if (m_text_node)
        m_text_node->set_data(m_text_control_core.value);

    // The relevant value is read from the text node, so this has to come after the text node is updated.
    if (m_text_control_core.value != old_value)
        relevant_value_was_changed();

    update_shadow_tree();
}

// NB: The fragment parser appends the attributes of an element that it made, which is new and not connected, so no
//     script, observer or style can see the element until the parser inserts it. Only the attribute change steps of
//     the element itself could tell that the steps for the checked and value attributes did not run yet:
//     - The type change steps read the value and the checkedness, and run the steps left to the reset algorithm first.
//       When they then set the value attribute to the value, the steps they skip for it would only sanitize that value
//       once more.
//     - The steps for the value and checked attributes do not read each other's results.
//     - The steps for the other attributes only read the value or the checkedness in other states than the Text and
//       Checkbox states, which are the only ones the fragment parser makes. For example, the multiple attribute does
//       in the Email state and the min, max and step attributes do in the Range state.
//     The reset algorithm then sets the value, the checkedness, their dirty flags and the user validity as the steps it
//     replaces would have, which only ever leave those flags false on a new element.
void HTMLInputElement::run_attribute_change_steps_left_to_reset()
{
    if (auto value = attribute(HTML::AttributeNames::value); value.has_value())
        value_attribute_changed(value);
    if (has_attribute(HTML::AttributeNames::checked))
        checked_attribute_changed(true);
}

// https://html.spec.whatwg.org/multipage/input.html#input-type-change
void HTMLInputElement::type_attribute_changed(TypeAttributeState old_state, TypeAttributeState new_state)
{
    // NB: The steps below apply when the type attribute changes state. Re-setting the attribute to a value that
    //     parses to the same state must not reset the element's internals; some sites re-set type="file" on a
    //     hidden upload input on every keystroke, and rebuilding the internal shadow tree each time is wasteful.
    if (old_state == new_state)
        return;

    // NB: A focused input changing type can change whether it is sensitive, such as a password field.
    if (document().focused_area().ptr() == this)
        document().page().client().page_did_change_input_method_context();

    // OPTIMIZATION: An element that cannot record a state change, such as one that is not connected, has no use for
    //               the states it matched before the change, nor for the ones it matches after it. Only a form owner,
    //               which restyles its default button as well, takes the :default state the element had.
    auto can_record_state_changes = CSS::can_record_element_state_change(*this);
    auto was_default = (can_record_state_changes || form()) && SelectorMatching::element_matches_state(*this, CSS::PseudoClass::Default);
    auto was_read_write = can_record_state_changes && SelectorMatching::element_matches_state(*this, CSS::PseudoClass::ReadWrite);
    auto was_in_value_mode = has_type_fact(old_state, DOM::RustFFI::INPUT_FACT_VALUE_MODE_VALUE);
    auto is_in_value_mode = has_type_fact(new_state, DOM::RustFFI::INPUT_FACT_VALUE_MODE_VALUE);

    if (can_record_state_changes && has_type_fact(old_state, DOM::RustFFI::INPUT_FACT_CHECKED_APPLIES) != has_type_fact(new_state, DOM::RustFFI::INPUT_FACT_CHECKED_APPLIES)) {
        CSS::Invalidation::invalidate_style_after_checked_state_change(*this);
    }

    // 1. If the previous state of the element's type attribute put the value IDL attribute in the value mode, and the element's
    //    value is not the empty string, and the new state of the element's type attribute puts the value IDL attribute in either
    //    the default mode or the default/on mode, then set the element's value content attribute to the element's value.
    if (was_in_value_mode && !m_text_control_core.value.is_empty() && has_type_fact(new_state, DOM::RustFFI::INPUT_FACT_VALUE_MODE_DEFAULT | DOM::RustFFI::INPUT_FACT_VALUE_MODE_DEFAULT_ON)) {
        set_attribute_value(HTML::AttributeNames::value, m_text_control_core.value);
    }

    // 2. Otherwise, if the previous state of the element's type attribute put the value IDL attribute in any mode other
    //    than the value mode, and the new state of the element's type attribute puts the value IDL attribute in the value mode,
    //    then set the value of the element to the value of the value content attribute, if there is one, or the empty string
    //    otherwise, and then set the control's dirty value flag to false.
    else if (!was_in_value_mode && is_in_value_mode) {
        if (auto value = attribute(HTML::AttributeNames::value); value.has_value())
            m_text_control_core.value = value.release_value();
        else
            m_text_control_core.value = {};
        set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, false);
        set_value_was_last_changed_by_user_edit(false);
    }

    // 3. Otherwise, if the previous state of the element's type attribute put the value IDL attribute in any mode other
    //    than the filename mode, and the new state of the element's type attribute puts the value IDL attribute in the filename mode,
    //    then set the value of the element to the empty string.
    else if (!has_type_fact(old_state, DOM::RustFFI::INPUT_FACT_VALUE_MODE_FILENAME) && has_type_fact(new_state, DOM::RustFFI::INPUT_FACT_VALUE_MODE_FILENAME)) {
        m_text_control_core.value = {};
    }

    // 4. Update the element's rendering and behavior to the new state's.
    set_class_state(to_underlying(new_state));
    if (auto* state = m_type_specific_state.ptr()) {
        state->search_clear_button = nullptr;
        // NB: Only an image button shows the image it fetched, so only one hears of changes to the image.
        if (new_state == TypeAttributeState::ImageButton)
            state->image_button_image_provider.register_with_decoded_image_data_if_needed();
        else
            state->image_button_image_provider.unregister_with_decoded_image_data_if_needed();
    }
    // NB: Which box the element gets depends on its state.
    set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::HTMLInputElementTypeAttribute);
    // Only the Image Button state maps align, border, width, height, hspace and vspace to hints,
    // so entering or leaving it changes the element's hints without any attribute changing.
    if ((old_state == TypeAttributeState::ImageButton) != (new_state == TypeAttributeState::ImageButton))
        CSS::republish_presentational_hints(*this);
    update_radio_button_group_registration();
    if (auto* form = this->form(); form && (is_submit_button(old_state) || is_submit_button(new_state))) {
        submit_button_state_changed();
        form_default_button_state_maybe_changed(*form, *this, was_default);
    } else if (can_record_state_changes) {
        CSS::Invalidation::invalidate_style_after_default_state_change(*this, was_default);
    }
    if (can_record_state_changes)
        CSS::Invalidation::invalidate_style_after_read_write_state_change(*this, was_read_write);
    // NB: Only the element and the elements in its shadow tree can stop or start supporting keyboard input here, and
    //     none of them can record a state change while the element is not connected.
    if (is_connected())
        CSS::Invalidation::invalidate_style_after_focused_element_keyboard_input_change(document());
    clear_element_reference_pseudo_elements();
    auto should_materialize_shadow_tree = shadow_root() || installed_style_needs_shadow_tree();
    set_shadow_root(nullptr);
    // NB: The shadow tree is made again below only where it is needed, so nothing of the old one may stay referenced.
    m_text_node = nullptr;
    m_text_input_parts = nullptr;
    if (auto* state = m_type_specific_state.ptr()) {
        state->image_button_alt_text_node = nullptr;
        state->date_time_fields_container = nullptr;
        state->date_time_fields.clear();
    }
    if (should_materialize_shadow_tree)
        create_shadow_tree_if_needed();

    // 5. Signal a type change for the element. (The Radio Button state uses this, in particular.)
    // NB: libweb_rust runs the steps of the Radio Button state, see Rust/src/html/radio_button_group.rs.
    DOM::RustFFI::rust_html_input_signal_a_type_change(this);

    // 6. Invoke the value sanitization algorithm, if one is defined for the type attribute's new state.
    m_text_control_core.value = sanitize_value(*this, move(m_text_control_core.value));
    // NB: The text node of the editor, made again with the shadow tree above, holds the value from before it was
    //     sanitized.
    if (auto* text_input_parts = m_text_input_parts.ptr(); m_text_node && text_input_parts && m_text_node->parent() == text_input_parts->inner_text_element.ptr())
        m_text_node->set_data(m_text_control_core.value);

    // 7. Let previouslySelectable be true if setRangeText() previously applied to the element, and false otherwise.
    auto previously_selectable = has_type_fact(old_state, DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES);

    // 8. Let nowSelectable be true if setRangeText() now applies to the element, and false otherwise.
    auto now_selectable = has_type_fact(new_state, DOM::RustFFI::INPUT_FACT_SELECTION_APPLIES);

    // 9. If previouslySelectable is false and nowSelectable is true, set the element's text entry cursor position to the
    //    beginning of the text control, and set its selection direction to "none".
    if (!previously_selectable && now_selectable) {
        set_the_selection_range(0, 0);
        m_text_control_core.selection_direction = to_underlying(SelectionDirection::None);
    }
}

// OPTIMIZATION: An input that generates no box needs no shadow tree, which is rendering state only. So the tree is made
//               as the style update installs a style of the input that is not display:none and not in a display:none
//               subtree, and its elements arrive in the next pass of that same style update, before layout reads them.
//               An input that is display:none, such as the hidden edit field of a list row, never makes one.
GC::Ptr<DOM::Text> HTMLInputElement::ensure_text_node()
{
    if (m_text_node)
        return m_text_node;
    auto* text_input_parts = m_text_input_parts.ptr();
    if (!text_input_parts || !text_input_parts->inner_text_element)
        return nullptr;
    // NB: An input without the node has an empty value, or a value that the steps that called this are about to show.
    m_text_node = DOM::Text::create(document(), m_text_control_core.value);
    if (type_state() == TypeAttributeState::Password)
        m_text_node->set_is_password_input({}, true);
    handle_maxlength_attribute();
    MUST(text_input_parts->inner_text_element->append_child(*m_text_node));
    return m_text_node;
}

bool HTMLInputElement::is_inner_editor_of_text_input(DOM::Element const& element)
{
    auto const* shadow_root = as_if<DOM::ShadowRoot>(element.root());
    if (!shadow_root || !shadow_root->is_user_agent_internal())
        return false;
    auto const* input = as_if<HTMLInputElement>(shadow_root->host());
    return input && input->m_text_input_parts && input->m_text_input_parts->inner_text_element.ptr() == &element;
}

bool HTMLInputElement::installed_style_needs_shadow_tree() const
{
    auto const& style = installed_style();
    return style && !has_flag(style.dependency_flags(), CSS::StyleRecordDependencyFlag::InDisplayNoneSubtree);
}

void HTMLInputElement::computed_properties_changed()
{
    if (installed_style_needs_shadow_tree())
        create_shadow_tree_if_needed();
    update_shadow_tree();
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-src
WebIDL::ExceptionOr<void> HTMLInputElement::handle_src_attribute(Utf16View value)
{
    if (type_state() != TypeAttributeState::ImageButton)
        return {};

    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The image is fetched once the element is adopted into another document.
    if (document().is_temporary_document_for_fragment_parsing())
        return {};

    auto& state = ensure_type_specific_state();
    state.last_src_value = Utf16String::from_utf16(value);

    // 1. Let url be the result of encoding-parsing a URL given the src attribute's value, relative to the element's
    //    node document.
    auto url = document().encoding_parse_url(value);

    // 2. If url is failure, then return.
    if (!url.has_value())
        return {};

    // 3. Let request be a new request whose URL is url, client is the element's node document's relevant settings
    //    object, destination is "image", initiator type is "input", credentials mode is "include", and whose
    //    use-URL-credentials flag is set.
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(url.release_value());
    request->set_client(document().relevant_settings_object().address());
    request->set_destination(Fetch::Infrastructure::Request::Destination::Image);
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Input);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);

    // 4. Fetch request, with processResponseEndOfBody set to the following steps given response response:
    // NB: Fetching the image must delay the load event of the element's node document until the task that is queued by
    //     the networking task source once the resource has been fetched (defined below) has been run.
    state.load_event_delayer.emplace(document());

    state.image_button_image_provider.unregister_with_decoded_image_data_if_needed();
    state.resource_request = SharedResourceRequest::get_or_create(document(), *request);
    CSS::record_element_replaced_content_input(*this);
    state.resource_request->add_callbacks(
        GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            self.m_type_specific_state->image_button_image_provider.register_with_decoded_image_data_if_needed();
            CSS::record_element_replaced_content_input(self);
            // 1. If the download was successful and the image is available, queue an element task on the user interaction
            //    task source given the input element to fire an event named load at the input element.
            self.queue_an_element_task(HTML::Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(self), [](auto& self) {
                self.dispatch_event(DOM::Event::create(HTML::EventNames::load,
                    HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self))));
            }));

            self.m_type_specific_state->load_event_delayer.clear();
            self.update_image_button_alt_text_shadow_tree();
            self.set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::HTMLInputElementSrcAttribute);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            // 2. Otherwise, if the fetching process fails without a response from the remote server, or completes but the
            //    image is not a valid or supported image, then queue an element task on the user interaction task source
            //    given the input element to fire an event named error on the input element.
            self.queue_an_element_task(HTML::Task::Source::UserInteraction, GC::create_function(GC::Heap::the(), GC::captures(self), [](auto& self) {
                self.dispatch_event(DOM::Event::create(HTML::EventNames::error,
                    HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self))));
            }));

            self.m_type_specific_state->load_event_delayer.clear();
            CSS::record_element_replaced_content_input(self);

            // NB: The element may have been rendering as blank space while the load was pending;
            //     now that the load failed it renders its alt text instead.
            self.update_image_button_alt_text_shadow_tree();
            self.set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::HTMLInputElementSrcAttribute);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            self.m_type_specific_state->load_event_delayer.clear();
        }));

    if (state.resource_request->needs_fetching()) {
        state.resource_request->fetch_resource(request);
    }
    update_image_button_alt_text_shadow_tree();

    return {};
}

HTMLInputElement::TypeAttributeState HTMLInputElement::parse_type_attribute(Utf16View type)
{
    // OPTIMIZATION: Only a keyword of the same length can match, which rules out most keywords without a comparison.
    auto length = type.length_in_code_units();
#define __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE(keyword, state)                           \
    if (length == keyword##sv.length() && type.equals_ignoring_ascii_case(keyword##sv)) \
        return HTMLInputElement::TypeAttributeState::state;
    ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTES
#undef __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE

    // The missing value default and the invalid value default are the Text state.
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:missing-value-default
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:invalid-value-default
    return HTMLInputElement::TypeAttributeState::Text;
}

Utf16FlyString HTMLInputElement::type() const
{
    // FIXME: This should probably be `Reflect` in the IDL.
    switch (type_state()) {
#define __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE(keyword, state) \
    case TypeAttributeState::state:                           \
        return keyword##_utf16_fly_string;
        ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTES
#undef __ENUMERATE_HTML_INPUT_TYPE_ATTRIBUTE
    }

    VERIFY_NOT_REACHED();
}

void HTMLInputElement::set_type(Utf16View type)
{
    set_attribute_value(HTML::AttributeNames::type, type);
}

// https://drafts.csswg.org/css-color/#parse-a-css-color-value
static RefPtr<CSS::StyleValue const> parse_a_css_color_value(Utf16View input)
{
    // 1. Parse input as a <color>. If the result is failure, return failure; otherwise, let color be the result.
    auto color = parse_css_type(CSS::Parser::ParsingParams {}, input, CSS::ValueType::Color);
    if (!color)
        return nullptr;

    // 3. Let used color be the result of resolving color to a used color. If the value of other properties on the
    //    element a <color> is on is required to do the resolution (such as resolving a 'currentcolor' or system
    //    color), use element if it was passed, or the initial values of the properties if not.
    // 4. Return used color.
    // NB: The used color is resolved against the initial values when it is converted to a color space.
    return color;
}

// NB: Resolves color to a used color against the initial values of the properties, and converts it to the color
//     space of color_type.
static Array<float, 4> used_color_components_in_color_space(CSS::StyleValue const& color, CSS::ColorStyleValue::ColorType color_type)
{
    auto resolved = CSS::StyleValueFFI::rust_style_value_to_color_components(color.rust_style_value_data(), nullptr, to_underlying(color_type));
    if (!resolved.resolved)
        return { 0, 0, 0, 1 };

    // NB: Converting a color with infinite components to another color space can produce infinite or NaN
    //     components, which serialize to strings that do not parse as a color. Keep the components finite.
    Array<float, 4> components;
    for (size_t i = 0; i < components.size(); ++i) {
        auto component = resolved.components[i];
        components[i] = isnan(component) ? 0.0f : clamp(component, NumericLimits<float>::lowest(), NumericLimits<float>::max());
    }
    return components;
}

Color HTMLInputElement::value_as_color() const
{
    auto color = parse_a_css_color_value(m_text_control_core.value);
    if (!color)
        return Color::Black;
    return color->to_color({}).value_or(Color::Black);
}

// https://html.spec.whatwg.org/multipage/input.html#update-a-color-well-control-color
// NB: This returns the string that the element's value is set to, as the value sanitization algorithm does.
//     Callers that are about to set the element's value to element_value pass it, as the value sanitization
//     algorithm runs before the new value is stored.
Utf16String HTMLInputElement::update_a_color_well_control_color(Utf16View element_value) const
{
    // 1. Assert: element is an input element whose type attribute is in the Color state.
    VERIFY(type_state() == TypeAttributeState::Color);

    // 2. Let value be the result of running these steps:
    auto value = [&] {
        // 1. If element's dirty value flag is false, then return the result of getting an attribute by namespace and
        //    local name given null, "value", and element.
        if (!has_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE))
            return get_attribute_value(AttributeNames::value);

        // 2. Return element's value.
        return Utf16String::from_utf16(element_value);
    }();

    // 3. Let color be the result of parsing value.
    auto color = parse_a_css_color_value(value);

    // 4. If color is failure, then set color to opaque black.
    if (!color)
        color = CSS::ColorStyleValue::create_from_color(Color::Black, CSS::ColorSyntax::Legacy);

    // 5. Set element's value to the result of serializing a color well control color given element and color.
    return serialize_a_color_well_control_color(*color);
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-colorspace
HTMLInputElement::ColorSpaceState HTMLInputElement::color_space_state() const
{
    // The attribute's missing value default and invalid value default are both the Limited sRGB state.
    if (auto value = attribute(AttributeNames::colorspace); value.has_value() && value->equals_ignoring_ascii_case(u"display-p3"sv))
        return ColorSpaceState::DisplayP3;
    return ColorSpaceState::LimitedSRGB;
}

// https://html.spec.whatwg.org/multipage/input.html#serialize-a-color-well-control-color
Utf16String HTMLInputElement::serialize_a_color_well_control_color(CSS::StyleValue const& color) const
{
    // 1. Assert: element is an input element whose type attribute is in the Color state.
    VERIFY(type_state() == TypeAttributeState::Color);

    // 2. Let htmlCompatible be false.
    bool html_compatible = false;

    // 3. If element's alpha attribute is not specified, then set color's alpha component to be fully opaque.
    // NB: Converting color to another color space keeps its alpha component, so this is applied as part of the
    //     conversion below.
    auto has_alpha_attribute = has_attribute(AttributeNames::alpha);
    auto convert_color = [&](CSS::ColorStyleValue::ColorType color_type) {
        auto components = used_color_components_in_color_space(color, color_type);
        if (!has_alpha_attribute)
            components[3] = 1.0f;
        return components;
    };

    Array<float, 4> components;
    CSS::ColorStyleValue::ColorType color_type;

    // 4. If element's colorspace attribute is in the Limited sRGB state:
    if (color_space_state() == ColorSpaceState::LimitedSRGB) {
        // 1. Set color to color converted to the 'srgb' color space.
        color_type = CSS::ColorStyleValue::ColorType::sRGB;
        components = convert_color(color_type);

        // 2. Round each of color's components so they are in the range 0 to 255, inclusive. Components are to be
        //    rounded towards +∞.
        for (auto& component : components)
            component = floorf(clamp(component * 255.0f, 0.0f, 255.0f) + 0.5f);

        // 3. If element's alpha attribute is not specified, then set htmlCompatible to true.
        if (!has_alpha_attribute) {
            html_compatible = true;
        }
        // NOTE: This intentionally uses a different serialization path for compatibility with an earlier version of
        //       the color well control.
        // 4. Otherwise, set color to color converted using the 'color()' function.
        else {
            for (auto& component : components)
                component /= 255.0f;
        }
    }
    // Otherwise:
    else {
        // 1. Assert: element's colorspace attribute is in the Display P3 state.
        VERIFY(color_space_state() == ColorSpaceState::DisplayP3);

        // 2. Set color to color converted to the 'display-p3' color space.
        color_type = CSS::ColorStyleValue::ColorType::DisplayP3;
        components = convert_color(color_type);
    }

    // 5. Return the result of serializing color. If htmlCompatible is true, then do so with HTML-compatible
    //    serialization requested.
    // https://drafts.csswg.org/css-color-4/#HTML-compatible-serialization-of-srgb
    if (html_compatible)
        return Utf16String::formatted("#{:02x}{:02x}{:02x}", static_cast<u8>(components[0]), static_cast<u8>(components[1]), static_cast<u8>(components[2]));

    auto serialized_color = CSS::ColorFunctionStyleValue::create(
        color_type,
        CSS::NumberStyleValue::create(components[0]),
        CSS::NumberStyleValue::create(components[1]),
        CSS::NumberStyleValue::create(components[2]),
        CSS::NumberStyleValue::create(components[3]));
    return serialized_color->to_utf16_string(CSS::SerializationMode::Normal);
}

static Optional<double> optional_number(DOM::RustFFI::InputNumber number)
{
    if (!number.has_value)
        return {};
    return number.value;
}

// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-string-number
Optional<double> HTMLInputElement::convert_string_to_number(Utf16View input) const
{
    return optional_number(DOM::RustFFI::rust_html_input_convert_string_to_number(this, Utf16String::from_utf16(input).into_raw()));
}

// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-number-string
Utf16String HTMLInputElement::convert_number_to_string(double input) const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_input_convert_number_to_string(this, input));
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-min
Optional<double> HTMLInputElement::min() const
{
    return optional_number(DOM::RustFFI::rust_html_input_minimum(this));
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-max
Optional<double> HTMLInputElement::max() const
{
    return optional_number(DOM::RustFFI::rust_html_input_maximum(this));
}

Optional<double> HTMLInputElement::allowed_value_step() const
{
    return optional_number(DOM::RustFFI::rust_html_input_allowed_value_step(this));
}

// https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm
Utf16String HTMLInputElement::value_sanitization_algorithm(Utf16View value) const
{
    return sanitize_value(*this, Utf16String::from_utf16(value));
}

void HTMLInputElement::update_radio_button_group_registration()
{
    // NB: libweb_rust keeps the radio button groups, see Rust/src/html/radio_button_group.rs. An element that is not a
    //     radio button and is registered with no group has nothing to update.
    if (type_state() != TypeAttributeState::RadioButton && !m_radio_button_group_membership.scope)
        return;
    DOM::RustFFI::rust_html_input_update_radio_button_group_registration(this);
}

void HTMLInputElement::inserted()
{
    Base::inserted();

    // NB: The user-agent shadow tree is rendering state. It is created when a style update installs a style that gives
    //     the connected control a box, see installed_style_needs_shadow_tree(). Creating it in the insertion steps
    //     would also materialize controls in detached and short-lived trees, and in display:none ones.

    // https://html.spec.whatwg.org/multipage/input.html#radio-button-state-(type=radio)
    // When any of the following phenomena occur, if the element's checkedness state is true after the occurrence,
    // the checkedness state of all the other elements in the same radio button group must be set to false:
    // ...
    // - The element becomes connected.
    // NB: Registering the element with its radio button group sets the checkedness of the other elements in the
    //     group to false.
    update_radio_button_group_registration();

    // NB: Whether the placeholder shows can have changed while the element was inserted.
    CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
}

void HTMLInputElement::removed_from(IsSubtreeRoot is_subtree_root, DOM::Node* old_ancestor, DOM::Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);
    update_radio_button_group_registration();
}

void HTMLInputElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    update_radio_button_group_registration();
}

void HTMLInputElement::form_owner_changed()
{
    update_radio_button_group_registration();
}

EventResult HTMLInputElement::handle_return_key(Utf16FlyString const&)
{
    // NB: Without a default button, only a field that blocks implicit submission submits its form on Enter.
    auto* form = this->form();
    if (form && (form_default_button(*form) || blocks_implicit_submission()))
        implicitly_submit_form(*form);
    else if (has_uncommitted_changes())
        commit_pending_changes();
    return EventResult::Handled;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#field-that-blocks-implicit-submission
bool HTMLInputElement::blocks_implicit_submission() const
{
    switch (type_state()) {
    case TypeAttributeState::Text:
    case TypeAttributeState::Search:
    case TypeAttributeState::Telephone:
    case TypeAttributeState::URL:
    case TypeAttributeState::Email:
    case TypeAttributeState::Password:
    case TypeAttributeState::Date:
    case TypeAttributeState::Month:
    case TypeAttributeState::Week:
    case TypeAttributeState::Time:
    case TypeAttributeState::LocalDateAndTime:
    case TypeAttributeState::Number:
        return true;
    default:
        return false;
    }
}

// NB: libweb_rust runs the legacy activation behaviors, see Rust/src/html/radio_button_group.rs.
void HTMLInputElement::legacy_pre_activation_behavior()
{
    DOM::RustFFI::rust_html_input_legacy_pre_activation_behavior(this);
}

void HTMLInputElement::legacy_cancelled_activation_behavior()
{
    DOM::RustFFI::rust_html_input_legacy_canceled_activation_behavior(this);
}

void HTMLInputElement::legacy_cancelled_activation_behavior_was_not_called()
{
    DOM::RustFFI::rust_html_input_legacy_canceled_activation_behavior_was_not_run(this);
}

GC::Ptr<DecodedImageData> HTMLInputElement::image_data() const
{
    if (auto const* state = m_type_specific_state.ptr(); state && state->resource_request)
        return state->resource_request->image_data();
    return nullptr;
}

bool HTMLInputElement::is_image_pending() const
{
    // NB: A freshly created request that has not started fetching yet counts as pending too.
    auto const* state = m_type_specific_state.ptr();
    return state && state->resource_request && (state->resource_request->needs_fetching() || state->resource_request->is_fetching());
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
i32 HTMLInputElement::default_tab_index_value() const
{
    // See the base function for the spec comments.
    return 0;
}

//  https://html.spec.whatwg.org/multipage/input.html#dom-input-maxlength
WebIDL::Long HTMLInputElement::max_length() const
{
    // The maxLength IDL attribute must reflect the maxlength content attribute, limited to only non-negative numbers.
    if (auto maxlength_string = get_attribute(HTML::AttributeNames::maxlength); maxlength_string.has_value()) {
        if (auto maxlength = parse_non_negative_integer(*maxlength_string); maxlength.has_value() && *maxlength <= 2147483647)
            return *maxlength;
    }
    return -1;
}

// https://html.spec.whatwg.org/multipage/input.html#the-size-attribute
WebIDL::UnsignedLong HTMLInputElement::size() const
{
    // The size attribute, if specified, must have a value that is a valid non-negative integer greater than zero.
    // The size IDL attribute is limited to only positive numbers and has a default value of 20.
    if (auto size_string = get_attribute(HTML::AttributeNames::size); size_string.has_value()) {
        if (auto size = parse_non_negative_integer(*size_string); size.has_value() && *size != 0 && *size <= 2147483647)
            return *size;
    }
    return 20;
}

Optional<u32> HTMLInputElement::number_input_size_in_characters() const
{
    if (auto size = DOM::RustFFI::rust_html_input_number_size_in_characters(this); size != 0)
        return size;
    return {};
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
WebIDL::UnsignedLong HTMLInputElement::height() const
{
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLInputElementHeight);

    // When the input element's type attribute is not in the Image Button state, then no image is available.
    if (type_state() != TypeAttributeState::ImageButton)
        return 0;

    // Return the rendered height of the image, in CSS pixels, if the image is being rendered.
    if (auto const* layout_node = this->layout_node(read); layout_node && Painting::has_committed_box(*layout_node))
        return Painting::content_height(*layout_node).to_int();

    // On setting [the width or height IDL attribute], they must act as if they reflected the respective content attributes of the same name.
    if (auto height_string = get_attribute(HTML::AttributeNames::height); height_string.has_value()) {
        if (auto height = parse_non_negative_integer(*height_string); height.has_value() && *height <= 2147483647)
            return *height;
    }

    // https://html.spec.whatwg.org/multipage/input.html#input-img-dimensions
    // If an image is available, then set naturalDimensions to the result of applying the default sizing algorithm
    // with that image's natural width, natural height, and natural aspect ratio, if any, using a default object size
    // of 300 by 150.
    if (auto data = image_data())
        return CSS::run_default_sizing_algorithm({}, {}, { data->intrinsic_width(), data->intrinsic_height(), data->intrinsic_aspect_ratio() }, { 300, 150 }).height().to_int();

    return 0;
}

void HTMLInputElement::set_height(WebIDL::UnsignedLong value)
{
    if (value > 2147483647)
        value = 0;

    set_attribute_value(HTML::AttributeNames::height, Utf16String::number(value));
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
WebIDL::UnsignedLong HTMLInputElement::width() const
{
    Layout::ForcedReadScope read { document() };
    const_cast<DOM::Document&>(document()).update_layout_if_needed_for_node(*this, DOM::UpdateLayoutReason::HTMLInputElementWidth);

    // When the input element's type attribute is not in the Image Button state, then no image is available.
    if (type_state() != TypeAttributeState::ImageButton)
        return 0;

    // Return the rendered width of the image, in CSS pixels, if the image is being rendered.
    if (auto const* layout_node = this->layout_node(read); layout_node && Painting::has_committed_box(*layout_node))
        return Painting::content_width(*layout_node).to_int();

    // On setting [the width or height IDL attribute], they must act as if they reflected the respective content attributes of the same name.
    if (auto width_string = get_attribute(HTML::AttributeNames::width); width_string.has_value()) {
        if (auto width = parse_non_negative_integer(*width_string); width.has_value() && *width <= 2147483647)
            return *width;
    }

    // https://html.spec.whatwg.org/multipage/input.html#input-img-dimensions
    // If an image is available, then set naturalDimensions to the result of applying the default sizing algorithm
    // with that image's natural width, natural height, and natural aspect ratio, if any, using a default object size
    // of 300 by 150.
    if (auto data = image_data())
        return CSS::run_default_sizing_algorithm({}, {}, { data->intrinsic_width(), data->intrinsic_height(), data->intrinsic_aspect_ratio() }, { 300, 150 }).width().to_int();

    return 0;
}

void HTMLInputElement::set_width(WebIDL::UnsignedLong value)
{
    if (value > 2147483647)
        value = 0;

    set_attribute_value(HTML::AttributeNames::width, Utf16String::number(value));
}

// AD-HOC: Fires the cancelable beforeinput event with the value that the user steps the element's value to, and answers
//         whether the stepping goes ahead.
bool HTMLInputElement::before_stepping_by_user_interaction(Utf16String const& value_as_string)
{
    // INTEROP: When the user steps the value, other engines first fire a cancelable beforeinput event with the new
    //          value, and leave the value alone if that event is canceled or makes the element's node document no
    //          longer fully active.
    //          We also leave it alone if the event changes the element's type or makes it immutable.
    auto type_state_before_event = type_state();
    UIEvents::InputEventOptions before_input_event_init;
    before_input_event_init.input_type = UIEvents::InputTypes::insertText;
    before_input_event_init.data = value_as_string;
    auto before_input_event = UIEvents::create_input_event_from_platform_event(UIEvents::EventNames::beforeinput, before_input_event_init, {}, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)));
    if (!dispatch_event(before_input_event) || !document().is_fully_active())
        return false;
    return type_state() == type_state_before_event && is_mutable();
}

// AD-HOC: Steps the value of the element for the user's interaction with its spin buttons or arrow keys, and fires the
//         events that such a change of the value fires.
void HTMLInputElement::step_for_user_interaction(StepDirection direction, CommitChange commit_change)
{
    if (type_state() != TypeAttributeState::Number || !is_mutable() || !allowed_value_step().has_value())
        return;

    auto outcome = DOM::RustFFI::rust_html_input_step_up_or_down(this, direction == StepDirection::Down, 1, true);
    if (outcome != DOM::RustFFI::StepOutcome::Stepped)
        return;

    set_has_uncommitted_changes(true);
    user_interaction_did_change_input_value(UIEvents::InputTypes::insertText, value());
    if (commit_change == CommitChange::Yes)
        commit_pending_changes();
}

bool HTMLInputElement::has_activation_behavior() const
{
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
    // Input activation runs this element's input activation behavior, if any,
    // and then popover target activation.
    // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button)
    // Button-state inputs have no input activation behavior.
    //
    // NB: Per spec, input elements have activation behavior even when those
    //     steps are a no-op. However, making a no-op input button the
    //     activation target prevents activation behavior on ancestor anchors.
    //     For compatibility with other browsers, let plain input buttons yield
    //     to ancestors.
    if (type_state() == TypeAttributeState::Button
        && !DOM::RustFFI::rust_html_popover_target_element(this))
        return false;

    return true;
}

// https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
void HTMLInputElement::activation_behavior(DOM::Event const& event)
{
    // The activation behavior for input elements are these steps:

    // 1. If element is not mutable, and element's type attribute is neither in the Checkbox nor in the Radio state, then return.
    if (!is_mutable() && !first_is_one_of(type_state(), TypeAttributeState::Checkbox, TypeAttributeState::RadioButton))
        return;

    // 2. Run element's input activation behavior, if any, and do nothing otherwise.
    run_input_activation_behavior(event).release_value_but_fixme_should_propagate_errors();

    // 3. If element has a form owner and element's type attribute is not in the Button state, then return.
    if (form() != nullptr && type_state() != TypeAttributeState::Button)
        return;

    // 4. Run the popover target attribute activation behavior given element and event's target.
    if (auto target = event.target()) {
        if (auto* target_node = as_if<DOM::Node>(*target))
            DOM::RustFFI::rust_html_run_popover_target_attribute_activation_behavior(this, target_node);
    }
}

bool HTMLInputElement::is_focusable() const
{
    return type_state() != TypeAttributeState::Hidden
        && enabled()
        && meets_focusable_area_rendering_requirements();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-being-missing
// NB: libweb_rust works out whether the element is suffering from being missing in the other states, see
//     Rust/src/html/input_state.rs.
bool HTMLInputElement::suffering_from_being_missing() const
{
    // NB: libweb_rust works out being missing in the other states, see Rust/src/html/input_state.rs.
    switch (type_state()) {
    case TypeAttributeState::FileUpload:
        // https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type%3Dfile)%3Asuffering-from-being-missing
        // If the element is required and the list of selected files is empty, then the element is suffering from being missing.
        return has_attribute(HTML::AttributeNames::required) && const_cast<HTMLInputElement&>(*this).files()->length() == 0;
    default:
        return false;
    }
}

// https://html.spec.whatwg.org/multipage/input.html#the-pattern-attribute%3Asuffering-from-a-pattern-mismatch
bool HTMLInputElement::suffering_from_a_pattern_mismatch() const
{
    // If the element's value is not the empty string, and either the element's multiple attribute is not specified or
    // it does not apply to the input element given its type attribute's current state, and the element has a compiled
    // pattern regular expression but that regular expression does not match the element's value, then the element is
    // suffering from a pattern mismatch.

    // If the element's value is not the empty string, and the element's multiple attribute is specified and applies to
    // the input element, and the element has a compiled pattern regular expression but that regular expression does not
    // match each of the element's values, then the element is suffering from a pattern mismatch.

    if (!pattern_applies())
        return false;

    auto value = this->value();
    if (value.is_empty())
        return false;

    auto regexp_object = compiled_pattern_regular_expression();
    if (!regexp_object.has_value())
        return false;

    if (has_attribute(HTML::AttributeNames::multiple) && multiple_applies()) {
        VERIFY(type_state() == HTMLInputElement::TypeAttributeState::Email);
        bool valid = true;

        value.for_each_split_view(',', SplitBehavior::Nothing, [&](auto const& value) {
            if (regexp_object->exec(value, 0) == regex::MatchResult::Match)
                return IterationDecision::Continue;

            valid = false;
            return IterationDecision::Break;
        });

        return !valid;
    }

    return regexp_object->exec(value.utf16_view(), 0) != regex::MatchResult::Match;
}

void HTMLInputElement::did_pick_date(Optional<Utf16String> picked_value)
{
    set_is_open(false);
    if (!has_date_picker() || !picked_value.has_value() || !is_mutable())
        return;
    commit_date_time_value(value_sanitization_algorithm(*picked_value));
}

void HTMLInputElement::commit_date_time_value(Utf16String new_value)
{
    if (new_value == m_text_control_core.value)
        return;

    // then when the user changes the element's value
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_DIRTY_VALUE, true);
    m_text_control_core.value = move(new_value);
    relevant_value_was_changed();
    update_shadow_tree();

    // the user agent must queue an element task on the user interaction task source
    user_interaction_did_change_input_value();

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // [...] any time the user commits the change, [...] set its user validity to true
    set_text_control_flag(DOM::RustFFI::TEXT_CONTROL_USER_VALIDITY, true);
    CSS::Invalidation::invalidate_style_after_validity_change(*this);

    // and fire an event named change at the input element, with the bubbles attribute initialized to true.
    auto change_event = create_event_for_element(*this, HTML::EventNames::change);
    change_event->set_bubbles(true);
    dispatch_event(*change_event);
}

void HTMLInputElement::set_is_open(bool is_open)
{
    if (is_open == this->is_open())
        return;

    ensure_type_specific_state().is_open = is_open;
    CSS::Invalidation::invalidate_style_after_input_open_state_change(*this, is_open);
}

bool HTMLInputElement::is_mutable() const
{
    return
        // https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-fe-mutable-3
        // A select element that is not disabled is mutable.
        enabled()

        // https://html.spec.whatwg.org/multipage/input.html#the-readonly-attribute:concept-fe-mutable
        // The readonly attribute is a boolean attribute that controls whether or not the user can edit the form control. When specified, the element is not mutable.
        && !(has_attribute(AttributeNames::readonly) && is_allowed_to_be_readonly());
}

}

// NB: The exports for the Rust bindings of HTMLInputElement, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/html_input_element.rs.
namespace Web::HTML {

enum class InputElementBoolean : u8 {
    Checked,
    Indeterminate,
};

enum class InputElementDimension : u8 {
    Height,
    Width,
};

extern "C" {
bool web_html_input_element_boolean(HTMLInputElement*, InputElementBoolean);
void web_html_input_element_set_boolean(HTMLInputElement*, InputElementBoolean, bool value);
u32 web_html_input_element_dimension(HTMLInputElement*, InputElementDimension);
void web_html_input_element_set_dimension(HTMLInputElement*, InputElementDimension, u32 value);
FlatPtr web_html_input_element_type(HTMLInputElement*);
void web_html_input_element_set_type(HTMLInputElement*, FlatPtr value);
Bindings::RustInterfaceCell* web_html_input_element_files(HTMLInputElement*);
void web_html_input_element_set_files(HTMLInputElement*, Bindings::RustInterfaceCell* files);
bool web_html_input_element_show_picker(DOM::RustFFI::HookException*, HTMLInputElement*);
}

bool web_html_input_element_boolean(HTMLInputElement* element, InputElementBoolean which)
{
    switch (which) {
    case InputElementBoolean::Checked:
        return element->checked();
    case InputElementBoolean::Indeterminate:
        return element->indeterminate();
    }
    VERIFY_NOT_REACHED();
}

void web_html_input_element_set_boolean(HTMLInputElement* element, InputElementBoolean which, bool value)
{
    switch (which) {
    case InputElementBoolean::Checked:
        element->set_checked(value);
        return;
    case InputElementBoolean::Indeterminate:
        element->set_indeterminate(value);
        return;
    }
    VERIFY_NOT_REACHED();
}

u32 web_html_input_element_dimension(HTMLInputElement* element, InputElementDimension which)
{
    switch (which) {
    case InputElementDimension::Height:
        return element->height();
    case InputElementDimension::Width:
        return element->width();
    }
    VERIFY_NOT_REACHED();
}

void web_html_input_element_set_dimension(HTMLInputElement* element, InputElementDimension which, u32 value)
{
    switch (which) {
    case InputElementDimension::Height:
        element->set_height(value);
        return;
    case InputElementDimension::Width:
        element->set_width(value);
        return;
    }
    VERIFY_NOT_REACHED();
}

FlatPtr web_html_input_element_type(HTMLInputElement* element)
{
    return element->type().into_raw();
}

void web_html_input_element_set_type(HTMLInputElement* element, FlatPtr value)
{
    auto string = Utf16String::from_raw(value);
    element->set_type(string);
}

Bindings::RustInterfaceCell* web_html_input_element_files(HTMLInputElement* element)
{
    return element->files().ptr();
}

void web_html_input_element_set_files(HTMLInputElement* element, Bindings::RustInterfaceCell* files)
{
    element->set_files(static_cast<FileAPI::FileList*>(files));
}

bool web_html_input_element_show_picker(DOM::RustFFI::HookException* exception, HTMLInputElement* element)
{
    auto result = element->show_picker();
    return DOM::completed_normally(*exception, result);
}

}
