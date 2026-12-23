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
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/MimeData.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibUnicode/DateTimeFormat.h>
#include <LibUnicode/Locale.h>
#include <LibWeb/CSS/Invalidation/FormControlInvalidator.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/SelectedFile.h>

namespace Web::HTML {

// NB: libweb_rust keeps what applies to an input element in each of its type attribute states, see
//     Rust/src/html/input_state.rs.
extern "C" Array<u32, DOM::RustFFI::INPUT_TYPE_STATE_COUNT> const ladybird_input_type_facts;

bool input_has_type_fact(HTMLInputElement const& input, u32 fact)
{
    return ladybird_input_type_facts.data()[to_underlying(input_type_state(input))] & fact;
}

Utf16FlyString input_type_keyword(HTMLInputElement const& input)
{
    return Utf16FlyString::adopt_raw(DOM::RustFFI::rust_html_input_type_keyword(&input));
}

bool input_is_checked(HTMLInputElement const& input)
{
    return DOM::RustFFI::rust_html_text_control_core(&input)->flags & DOM::RustFFI::INPUT_CHECKED;
}

// NB: libweb_rust works out the value and sets it, see Rust/src/html/input_state.rs.
Utf16String input_value(HTMLInputElement const& input)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_input_value(&input));
}

WebIDL::ExceptionOr<void> input_set_value(HTMLInputElement& input, Utf16View value)
{
    if (!DOM::RustFFI::rust_html_input_set_value(&input, Utf16String::from_utf16(value).into_raw()))
        return WebIDL::InvalidStateError::create("Setting value of input type file to non-empty string"_utf16);
    return {};
}

// NB: libweb_rust sets the value, see Rust/src/html/input_interaction.rs.
void input_set_slider_value_from_user(HTMLInputElement& input, double number)
{
    DOM::RustFFI::rust_html_input_set_slider_value_from_user(&input, number);
}

// NB: libweb_rust updates the selection, see Rust/src/html/file_input.rs.
void input_did_select_files(HTMLInputElement& input, Span<SelectedFile> selected_files, MultipleHandling multiple_handling)
{
    DOM::RustFFI::rust_html_input_file_picker_closed(&input);

    if (selected_files.is_empty()) {
        DOM::RustFFI::rust_html_input_did_dismiss_file_picker(&input);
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

    DOM::RustFFI::rust_html_input_update_the_file_selection(&input, files.ptr(), multiple_handling == MultipleHandling::Append);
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

bool run_input_step(HTMLInputElement& input, DOM::RustFFI::InputStep step, bool flag, DOM::Node* other)
{
    switch (step) {
    case DOM::RustFFI::InputStep::RemoveShadowRoot:
        input.set_shadow_root(nullptr);
        return false;
    case DOM::RustFFI::InputStep::RecordReplacedContentInput:
        CSS::record_element_replaced_content_input(input);
        return false;
    case DOM::RustFFI::InputStep::InstalledStyleNeedsShadowTree: {
        auto const& style = input.installed_style();
        return style && !has_flag(style.dependency_flags(), CSS::StyleRecordDependencyFlag::InDisplayNoneSubtree);
    }
    case DOM::RustFFI::InputStep::InvalidateStyleAfterPlaceholderShownChange:
        CSS::Invalidation::invalidate_style_after_placeholder_shown_change(input);
        return false;
    case DOM::RustFFI::InputStep::ComputedAppearanceIsTextfield: {
        auto style = input.computed_style();
        return style && style->appearance() == CSS::Appearance::Textfield;
    }
    case DOM::RustFFI::InputStep::ComputedAppearanceIsNone: {
        auto style = input.computed_style();
        return style && style->appearance() == CSS::Appearance::None;
    }
    case DOM::RustFFI::InputStep::ListenForDateTimeFieldsMousedown: {
        // NB: libweb_rust keeps the fields, see Rust/src/html/date_time_fields.rs.
        auto mousedown_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(input), GC::create_function(GC::Heap::the(), GC::captures(input), [](HTMLInputElement& self, DOM::Event* event) {
            if (event)
                DOM::RustFFI::rust_html_input_date_time_fields_mousedown(&self, as_if<DOM::Node>(event->target().ptr()));
        }));
        other->add_event_listener(UIEvents::EventNames::mousedown, mousedown_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::ListenForStepperButtonEvents: {
        auto& settings_object = HTML::relevant_settings_object(input);
        auto mouseup_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(input), [](auto& self, DOM::Event*) {
            DOM::RustFFI::rust_html_input_commit_pending_changes(&self);
        }));
        auto step_callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(input, flag), [](auto& self, auto& step_down, DOM::Event*) {
            DOM::RustFFI::rust_html_input_step_for_user_interaction(&self, step_down, false);
        }));
        other->add_event_listener(UIEvents::EventNames::mousedown, step_callback, {});
        other->add_event_listener(UIEvents::EventNames::mouseup, mouseup_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::ListenForPickerIndicatorClick: {
        auto open_picker_callback = WebIDL::create_native_callback(HTML::relevant_settings_object(input), GC::create_function(GC::Heap::the(), GC::captures(input), [](auto& self, DOM::Event*) {
            DOM::RustFFI::rust_html_input_show_the_picker_if_applicable(&self);
        }));
        other->add_event_listener(UIEvents::EventNames::click, open_picker_callback, {});
        return false;
    }
    case DOM::RustFFI::InputStep::CheckednessChanged:
        CSS::StyleEngineFFI::style_engine_record_element_state(&input, CSS::StyleEngineFFI::FfiStateFact::Checked);
        CSS::StyleEngineFFI::style_engine_record_element_state(&input, CSS::StyleEngineFFI::FfiStateFact::Unchecked);

        // Checkedness decides value-missing validity: for a checkbox its own, and for a radio button
        // that of every member of its radio button group.
        CSS::Invalidation::invalidate_style_after_validity_change(input);

        Painting::push_form_control_paint_facts(input);
        input.set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::IndeterminatenessChanged:
        CSS::StyleEngineFFI::style_engine_record_element_state(&input, CSS::StyleEngineFFI::FfiStateFact::Indeterminate);
        Painting::push_form_control_paint_facts(input);
        input.set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case DOM::RustFFI::InputStep::ShowFilePicker: {
        auto allow_multiple_files = input.has_attribute(HTML::AttributeNames::multiple) ? AllowMultipleFiles::Yes : AllowMultipleFiles::No;
        input.document().page().did_request_file_picker(input, accepted_file_types(input), allow_multiple_files);
        return false;
    }
    case DOM::RustFFI::InputStep::ShowColorPicker:
        return input.document().page().did_request_color_picker(input, Color::from_bgra(DOM::RustFFI::rust_html_input_value_as_color(&input)));
    case DOM::RustFFI::InputStep::ShowDatePicker:
        return input.document().page().did_request_date_picker(input, input_type_keyword(input).to_utf16_string(), input_value(input),
            input.get_attribute(AttributeNames::min).value_or({}), input.get_attribute(AttributeNames::max).value_or({}));
    case DOM::RustFFI::InputStep::InputMethodContextChanged:
        input.document().page().client().page_did_change_input_method_context();
        return false;
    case DOM::RustFFI::InputStep::CanRecordStateChanges:
        return CSS::can_record_element_state_change(input);
    case DOM::RustFFI::InputStep::TypeStateChanged:
        // NB: Whether the element is a devolvable widget depends on its state.
        input.publish_dom_paint_facts();
        if (flag)
            CSS::republish_presentational_hints(input);
        input.clear_element_reference_pseudo_elements();
        return false;
    case DOM::RustFFI::InputStep::CloseDataListSuggestions:
        input.document().page().close_select_dropdown_of(input);
        return false;
    case DOM::RustFFI::InputStep::IsInputMethodComposing:
        return input.document().is_input_method_composing();
    }
    VERIFY_NOT_REACHED();
}

void format_date_time_parts(u8 pattern_components, double const* epoch_milliseconds, size_t sample_count, void* context, void (*on_part)(void*, size_t, DOM::RustFFI::DateTimePartKind, size_t))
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
