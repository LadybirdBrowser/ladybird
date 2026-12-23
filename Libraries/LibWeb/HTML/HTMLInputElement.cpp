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
#include <LibCore/MimeData.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibURL/Parser.h>
#include <LibUnicode/DateTimeFormat.h>
#include <LibUnicode/Locale.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/Infra/CharacterTypes.h>

namespace Web::HTML {

// NB: Keep the element from growing; its state moves to Rust over time.
static_assert(sizeof(HTMLInputElement) == 248);

HTMLInputElement::HTMLInputElement(DOM::RustMadePrefix prefix)
    : FormAssociatedTextControlElement(prefix)
{
    // NB: libweb_rust reads the parts of the shadow tree of the element, see Rust/src/html/input_shadow_tree.rs.
    static_assert(offsetof(HTMLInputElement, m_text_input_parts) == DOM::RustFFI::HTML_INPUT_ELEMENT_TEXT_INPUT_PARTS_OFFSET);
    static_assert(offsetof(TextInputParts, parts) == 0);
    static_assert(offsetof(HTMLInputElement, m_type_specific_state) == DOM::RustFFI::HTML_INPUT_ELEMENT_TYPE_SPECIFIC_STATE_OFFSET);
    static_assert(offsetof(TypeSpecificState, shadow_parts) == 0);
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

    static_assert(offsetof(HTMLInputElement, m_text_control_core) == sizeof(DOM::RustFFI::HTMLElementPrefix));
    static_assert(offsetof(HTMLInputElement, m_radio_button_group_membership) == offsetof(HTMLInputElement, m_text_control_core) + sizeof(DOM::RustFFI::TextControlCore));
}

HTMLInputElement::~HTMLInputElement() = default;

void HTMLInputElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    if (auto const* text_input_parts = m_text_input_parts.ptr()) {
        visitor.visit(text_input_parts->parts.inner_text_element);
        visitor.visit(text_input_parts->parts.placeholder_element);
        visitor.visit(text_input_parts->parts.placeholder_text_node);
    }
    visitor.visit(m_text_control_core.text_node);
    if (auto const* state = m_type_specific_state.ptr()) {
        auto const& parts = state->shadow_parts;
        visitor.visit(parts.slider_runnable_track);
        visitor.visit(parts.slider_progress_element);
        visitor.visit(parts.slider_thumb_container);
        visitor.visit(parts.slider_thumb);
        visitor.visit(parts.slider_ticks_element);
        visitor.visit(parts.image_button_alt_text_node);
        visitor.visit(parts.color_well_element);
        visitor.visit(parts.file_button);
        visitor.visit(parts.file_label);
        visitor.visit(parts.search_clear_button);
        visitor.visit(parts.up_button_element);
        visitor.visit(parts.down_button_element);
    }
    visitor.visit(m_radio_button_group_membership.legacy_pre_activation_behavior_checked_element_in_group);
    visitor.visit(m_radio_button_group_membership.scope);
}

HTMLInputElement::TypeSpecificState& HTMLInputElement::ensure_type_specific_state()
{
    if (!m_type_specific_state)
        m_type_specific_state = make<TypeSpecificState>();
    return *m_type_specific_state;
}

void HTMLInputElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);
    // NB: libweb_rust runs the adopting steps, see Rust/src/html/image_button.rs.
    DOM::RustFFI::rust_dom_run_class_adopting_steps(this, &old_document);
}

void HTMLInputElement::set_being_activated(bool activated)
{
    Base::set_being_activated(activated);
    if (first_is_one_of(type_state(), TypeAttributeState::Checkbox, TypeAttributeState::RadioButton)) {
        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
    }
}

// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
bool HTMLInputElement::indeterminate() const
{
    // The indeterminate getter steps are to return this's indeterminateness.
    return has_text_control_flag(DOM::RustFFI::INPUT_INDETERMINATE);
}

// NB: libweb_rust updates the selection, see Rust/src/html/file_input.rs.
void HTMLInputElement::did_select_files(Span<SelectedFile> selected_files, MultipleHandling multiple_handling)
{
    DOM::RustFFI::rust_html_input_file_picker_closed(this);

    if (selected_files.is_empty()) {
        DOM::RustFFI::rust_html_input_did_dismiss_file_picker(this);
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
        auto mime_type = Core::mime_type_for_upload(file_name.to_utf8());
        auto file = FileAPI::File::create(contents.value(), file_name, Utf16String::from_ascii_without_validation(mime_type.bytes()), selected_file.last_modified());
        files->add_file(file);
    }

    DOM::RustFFI::rust_html_input_update_the_file_selection(this, files.ptr(), multiple_handling == MultipleHandling::Append);
}

// NB: libweb_rust works out the value, see Rust/src/html/input_state.rs.
Utf16String HTMLInputElement::value() const
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_input_value(this));
}

static FileFilter accepted_file_types(HTMLInputElement const& input)
{
    FileFilter accepted_file_types;
    DOM::RustFFI::rust_html_input_accepted_file_types(&input, &accepted_file_types, [](void* context, DOM::RustFFI::AcceptedFileType type, size_t value) {
        auto& filter = *static_cast<FileFilter*>(context);
        switch (type) {
        case DOM::RustFFI::AcceptedFileType::Audio:
            filter.add_filter(FileFilter::FileType::Audio);
            return;
        case DOM::RustFFI::AcceptedFileType::Image:
            filter.add_filter(FileFilter::FileType::Image);
            return;
        case DOM::RustFFI::AcceptedFileType::Video:
            filter.add_filter(FileFilter::FileType::Video);
            return;
        case DOM::RustFFI::AcceptedFileType::MimeType:
            filter.add_filter(FileFilter::MimeType { Utf16String::adopt_raw(value) });
            return;
        case DOM::RustFFI::AcceptedFileType::Extension:
            filter.add_filter(FileFilter::Extension { Utf16String::adopt_raw(value) });
            return;
        }
        VERIFY_NOT_REACHED();
    });
    return accepted_file_types;
}

bool HTMLInputElement::run_input_step(DOM::RustFFI::InputStep step, bool flag, DOM::Node* other)
{
    switch (step) {
    case DOM::RustFFI::InputStep::RemoveShadowRoot:
        set_shadow_root(nullptr);
        return false;
    case DOM::RustFFI::InputStep::RecordReplacedContentInput:
        CSS::record_element_replaced_content_input(*this);
        return false;
    case DOM::RustFFI::InputStep::InstalledStyleNeedsShadowTree:
        return installed_style_needs_shadow_tree();
    case DOM::RustFFI::InputStep::EnsureTextInputParts:
        if (!m_text_input_parts)
            m_text_input_parts = make<TextInputParts>();
        return false;
    case DOM::RustFFI::InputStep::EnsureTypeSpecificState:
        ensure_type_specific_state();
        return false;
    case DOM::RustFFI::InputStep::InvalidateStyleAfterPlaceholderShownChange:
        CSS::Invalidation::invalidate_style_after_placeholder_shown_change(*this);
        return false;
    case DOM::RustFFI::InputStep::ComputedAppearanceIsTextfield: {
        auto style = computed_style();
        return style && style->appearance() == CSS::Appearance::Textfield;
    }
    case DOM::RustFFI::InputStep::ComputedAppearanceIsNone: {
        auto style = computed_style();
        return style && style->appearance() == CSS::Appearance::None;
    }
    case DOM::RustFFI::InputStep::ListenForDateTimeFieldsMousedown: {
        // NB: libweb_rust keeps the fields, see Rust/src/html/date_time_fields.rs.
        auto mousedown_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*this), GC::create_function(GC::Heap::the(), GC::captures(*this), [](HTMLInputElement& self, DOM::Event* event) {
            if (event)
                DOM::RustFFI::rust_html_input_date_time_fields_mousedown(&self, as_if<DOM::Node>(event->target().ptr()));
        }));
        other->add_event_listener(UIEvents::EventNames::mousedown, mousedown_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::ListenForStepperButtonEvents: {
        auto& settings_object = HTML::relevant_settings_object(*this);
        auto mouseup_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            DOM::RustFFI::rust_html_input_commit_pending_changes(&self);
        }));
        auto step_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(*this, flag), [](auto& self, auto& step_down, DOM::Event*) {
            DOM::RustFFI::rust_html_input_step_for_user_interaction(&self, step_down, false);
        }));
        other->add_event_listener(UIEvents::EventNames::mousedown, step_callback, {});
        other->add_event_listener(UIEvents::EventNames::mouseup, mouseup_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::ListenForPickerIndicatorClick: {
        auto open_picker_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(*this), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, DOM::Event*) {
            DOM::RustFFI::rust_html_input_show_the_picker_if_applicable(&self);
        }));
        other->add_event_listener(UIEvents::EventNames::click, open_picker_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::CheckednessChanged:
        CSS::StyleEngineFFI::style_engine_record_element_state(this, CSS::StyleEngineFFI::FfiStateFact::Checked);
        CSS::StyleEngineFFI::style_engine_record_element_state(this, CSS::StyleEngineFFI::FfiStateFact::Unchecked);

        // Checkedness decides value-missing validity: for a checkbox its own, and for a radio button
        // that of every member of its radio button group.
        CSS::Invalidation::invalidate_style_after_validity_change(*this);

        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::IndeterminatenessChanged:
        CSS::StyleEngineFFI::style_engine_record_element_state(this, CSS::StyleEngineFFI::FfiStateFact::Indeterminate);
        Painting::push_form_control_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::ShowFilePicker: {
        auto allow_multiple_files = has_attribute(HTML::AttributeNames::multiple) ? AllowMultipleFiles::Yes : AllowMultipleFiles::No;
        document().page().did_request_file_picker(*this, accepted_file_types(*this), allow_multiple_files);
        return false;
    }
    case DOM::RustFFI::InputStep::ShowColorPicker:
        return document().page().did_request_color_picker(*this, value_as_color());
    case DOM::RustFFI::InputStep::ShowDatePicker:
        return document().page().did_request_date_picker(*this, type().to_utf16_string(), value(),
            get_attribute(AttributeNames::min).value_or({}), get_attribute(AttributeNames::max).value_or({}));
    case DOM::RustFFI::InputStep::InputMethodContextChanged:
        document().page().client().page_did_change_input_method_context();
        return false;
    case DOM::RustFFI::InputStep::CanRecordStateChanges:
        return CSS::can_record_element_state_change(*this);
    case DOM::RustFFI::InputStep::TypeStateChanged:
        // NB: Whether the element is a devolvable widget depends on its state.
        publish_dom_paint_facts();
        if (flag)
            CSS::republish_presentational_hints(*this);
        clear_element_reference_pseudo_elements();
        return false;
    case DOM::RustFFI::InputStep::DropTextInputParts:
        m_text_input_parts = nullptr;
        return false;
    case DOM::RustFFI::InputStep::CloseDataListSuggestions:
        document().page().close_select_dropdown_of(*this);
        return false;
    case DOM::RustFFI::InputStep::IsInputMethodComposing:
        return document().is_input_method_composing();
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

// https://html.spec.whatwg.org/multipage/input.html#attr-input-placeholder
bool HTMLInputElement::shows_placeholder() const
{
    if (!relevant_value().is_empty())
        return false;
    if (!has_type_fact(DOM::RustFFI::INPUT_FACT_PLACEHOLDER_APPLIES))
        return false;
    return has_attribute(HTML::AttributeNames::placeholder);
}

// NB: libweb_rust sets the value, see Rust/src/html/input_interaction.rs. WebContent sets it through this.
void HTMLInputElement::set_slider_value_from_user(double number, CommitChange commit)
{
    DOM::RustFFI::rust_html_input_set_slider_value_from_user(this, number, commit == CommitChange::Yes);
}

void HTMLInputElement::did_receive_focus()
{
    auto focus_trigger = document().last_focus_trigger();
    DOM::RustFFI::rust_html_web_authentication_field_received_focus(this, focus_trigger == FocusTrigger::Click || focus_trigger == FocusTrigger::Key);

    if (has_date_picker())
        DOM::RustFFI::rust_html_input_date_time_fields_focus_changed(this, true, document().last_focus_trigger() == FocusTrigger::Click);

    // NB: The caret of a focused input is painted in its text node, which an input with no value has not made yet.
    if (!DOM::RustFFI::rust_html_input_shadow_tree_step(this, DOM::RustFFI::InputShadowTreeStep::EnsureTextNode, false))
        return;
    form_associated_element_to_text_node()->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto* text_input_parts = m_text_input_parts.ptr(); text_input_parts && text_input_parts->parts.placeholder_text_node)
        text_input_parts->parts.placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (has_selectable_text()) {
        if (document().last_focus_trigger() == FocusTrigger::Key)
            set_the_selection_range(0, NumericLimits<WebIDL::UnsignedLong>::max());
        else
            document().get_selection()->remove_all_ranges();
    }
}

void HTMLInputElement::did_lose_focus()
{
    DOM::RustFFI::rust_html_input_close_data_list_suggestions(this);
    reveal_cursor_in_control_if_pending();

    if (has_date_picker())
        DOM::RustFFI::rust_html_input_date_time_fields_focus_changed(this, false, false);

    if (auto text_node = form_associated_element_to_text_node())
        text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    if (auto* text_input_parts = m_text_input_parts.ptr(); text_input_parts && text_input_parts->parts.placeholder_text_node)
        text_input_parts->parts.placeholder_text_node->set_needs_repaint(InvalidateDisplayList::PaintCommands);

    DOM::RustFFI::rust_html_input_commit_changes_that_lost_focus(this);
}

bool HTMLInputElement::has_selectable_text() const
{
    return has_type_fact(DOM::RustFFI::INPUT_FACT_HAS_SELECTABLE_TEXT);
}

bool HTMLInputElement::installed_style_needs_shadow_tree() const
{
    auto const& style = installed_style();
    return style && !has_flag(style.dependency_flags(), CSS::StyleRecordDependencyFlag::InDisplayNoneSubtree);
}

void HTMLInputElement::computed_properties_changed()
{
    DOM::RustFFI::rust_html_input_shadow_tree_step(this, DOM::RustFFI::InputShadowTreeStep::ComputedPropertiesChanged, installed_style_needs_shadow_tree());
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

// https://drafts.csswg.org/css-color/#parse-a-css-color-value
// NB: libweb_rust parses the value, see Rust/src/html/color_well.rs.
Color HTMLInputElement::value_as_color() const
{
    return Color::from_bgra(DOM::RustFFI::rust_html_input_value_as_color(this));
}

static Optional<double> optional_number(DOM::RustFFI::InputNumber number)
{
    if (!number.has_value)
        return {};
    return number.value;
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
    DOM::RustFFI::rust_html_input_close_data_list_suggestions(this);
    Base::removed_from(is_subtree_root, old_ancestor, old_root);
    update_radio_button_group_registration();
}

void HTMLInputElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    update_radio_button_group_registration();
}

//  https://html.spec.whatwg.org/multipage/input.html#dom-input-maxlength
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

// NB: libweb_rust runs the activation behavior, see Rust/src/html/input_activation.rs.
bool HTMLInputElement::has_activation_behavior() const
{
    return DOM::RustFFI::rust_dom_has_activation_behavior(this);
}

bool HTMLInputElement::is_focusable() const
{
    return type_state() != TypeAttributeState::Hidden
        && enabled()
        && meets_focusable_area_rendering_requirements();
}

void HTMLInputElement::format_date_time_parts(u8 pattern_components, double const* epoch_milliseconds, size_t sample_count, void* context, void (*on_part)(void*, size_t, DOM::RustFFI::DateTimePartKind, size_t))
{
    Unicode::CalendarPattern pattern;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_YEAR)
        pattern.year = Unicode::CalendarPatternStyle::Numeric;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_MONTH)
        pattern.month = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_DAY)
        pattern.day = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_HOUR)
        pattern.hour = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_MINUTE)
        pattern.minute = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_SECOND)
        pattern.second = Unicode::CalendarPatternStyle::TwoDigit;

    using Kind = DOM::RustFFI::DateTimePartKind;
    auto formatter = Unicode::DateTimeFormat::create_for_pattern_options(Unicode::default_locale(), u"UTC"sv, pattern);
    for (size_t sample = 0; sample < sample_count; ++sample) {
        for (auto const& part : formatter->format_to_parts(epoch_milliseconds[sample])) {
            Optional<Kind> kind;
            if (part.type == u"literal"sv)
                kind = Kind::Literal;
            else if (part.type == u"year"sv)
                kind = Kind::Year;
            else if (part.type == u"month"sv)
                kind = Kind::Month;
            else if (part.type == u"day"sv)
                kind = Kind::Day;
            else if (part.type == u"hour"sv)
                kind = Kind::Hour;
            else if (part.type == u"minute"sv)
                kind = Kind::Minute;
            else if (part.type == u"second"sv)
                kind = Kind::Second;
            else if (part.type == u"dayPeriod"sv)
                kind = Kind::DayPeriod;
            if (kind.has_value())
                on_part(context, sample, *kind, Utf16String(part.value).into_raw());
        }
    }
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

extern "C" {
FlatPtr web_html_input_element_type(HTMLInputElement*);
}

FlatPtr web_html_input_element_type(HTMLInputElement* element)
{
    return element->type().into_raw();
}

}

// NB: What the steps of the input element, which libweb_rust runs, ask of C++.
namespace Web::DOM::RustFFI {

// https://html.spec.whatwg.org/multipage/input.html#attr-input-src
static NonnullRefPtr<Fetch::Infrastructure::Request> create_image_button_request(Document& document, URL::URL const& url)
{
    // 3. Let request be a new request whose URL is url, client is the element's node document's relevant settings
    //    object, destination is "image", initiator type is "input", credentials mode is "include", and whose
    //    use-URL-credentials flag is set.
    using Request = Fetch::Infrastructure::Request;
    auto request = Request::create();
    request->set_url(url);
    request->set_client(document.relevant_settings_object().address());
    request->set_destination(Request::Destination::Image);
    request->set_initiator_type(Request::InitiatorType::Input);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);
    return request;
}

size_t web_html_to_casefold(size_t string)
{
    return Utf16String::adopt_raw(string).to_casefold().into_raw();
}

void* web_html_input_element_image_request(Node* input, void const* raw_url)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    auto request = create_image_button_request(input->document(), url);
    return HTML::SharedResourceRequest::get_or_create(input->document(), *request).ptr();
}

void web_html_input_element_fetch_image(Node* input, void* raw_image_request)
{
    auto& image_request = *static_cast<HTML::SharedResourceRequest*>(raw_image_request);
    auto steps_for = [&](ImageElementFetchEnd fetch_end) {
        return GC::create_function(GC::Heap::the(), GC::captures(*input, fetch_end), [](auto& input, auto fetch_end) {
            rust_html_input_image_fetch_ended(&input, fetch_end);
        });
    };
    image_request.add_callbacks(steps_for(ImageElementFetchEnd::Loaded), steps_for(ImageElementFetchEnd::Failed), steps_for(ImageElementFetchEnd::Stopped));

    if (image_request.needs_fetching())
        image_request.fetch_resource(create_image_button_request(input->document(), image_request.url()));
}

}
