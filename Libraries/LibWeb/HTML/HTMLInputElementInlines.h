/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLInputElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16View.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/SelectedFile.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an input element in the payload of the element and in the class state of its core,
//     and runs its algorithms, see Rust/src/html/html_input_element.rs.

// https://html.spec.whatwg.org/multipage/input.html#attr-input-type
enum class InputTypeState : u8 {
    Hidden = DOM::RustFFI::INPUT_TYPE_STATE_HIDDEN,
    Text = DOM::RustFFI::INPUT_TYPE_STATE_TEXT,
    Search = DOM::RustFFI::INPUT_TYPE_STATE_SEARCH,
    Telephone = DOM::RustFFI::INPUT_TYPE_STATE_TELEPHONE,
    URL = DOM::RustFFI::INPUT_TYPE_STATE_URL,
    Email = DOM::RustFFI::INPUT_TYPE_STATE_EMAIL,
    Password = DOM::RustFFI::INPUT_TYPE_STATE_PASSWORD,
    Date = DOM::RustFFI::INPUT_TYPE_STATE_DATE,
    Month = DOM::RustFFI::INPUT_TYPE_STATE_MONTH,
    Week = DOM::RustFFI::INPUT_TYPE_STATE_WEEK,
    Time = DOM::RustFFI::INPUT_TYPE_STATE_TIME,
    LocalDateAndTime = DOM::RustFFI::INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME,
    Number = DOM::RustFFI::INPUT_TYPE_STATE_NUMBER,
    Range = DOM::RustFFI::INPUT_TYPE_STATE_RANGE,
    Color = DOM::RustFFI::INPUT_TYPE_STATE_COLOR,
    Checkbox = DOM::RustFFI::INPUT_TYPE_STATE_CHECKBOX,
    RadioButton = DOM::RustFFI::INPUT_TYPE_STATE_RADIO_BUTTON,
    FileUpload = DOM::RustFFI::INPUT_TYPE_STATE_FILE_UPLOAD,
    SubmitButton = DOM::RustFFI::INPUT_TYPE_STATE_SUBMIT_BUTTON,
    ImageButton = DOM::RustFFI::INPUT_TYPE_STATE_IMAGE_BUTTON,
    ResetButton = DOM::RustFFI::INPUT_TYPE_STATE_RESET_BUTTON,
    Button = DOM::RustFFI::INPUT_TYPE_STATE_BUTTON,
};

inline InputTypeState input_type_state(HTMLInputElement const& input)
{
    return static_cast<InputTypeState>(input.class_state());
}

// Returns the keyword of the state of the type attribute.
Utf16FlyString input_type_keyword(HTMLInputElement const&);

// Returns whether the INPUT_FACT_* `fact` holds for the input element in the state of its type attribute.
// https://html.spec.whatwg.org/multipage/input.html#do-not-apply
WEB_API bool input_has_type_fact(HTMLInputElement const&, u32 fact);

WEB_API bool input_is_checked(HTMLInputElement const&);

WEB_API Utf16String input_value(HTMLInputElement const&);
WEB_API WebIDL::ExceptionOr<void> input_set_value(HTMLInputElement&, Utf16View);
WEB_API void input_set_slider_value_from_user(HTMLInputElement&, double);

enum class MultipleHandling {
    Replace,
    Append,
};
WEB_API void input_did_select_files(HTMLInputElement&, Span<SelectedFile>, MultipleHandling = MultipleHandling::Replace);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
bool run_input_step(HTMLInputElement&, DOM::RustFFI::InputStep, bool flag, DOM::Node* other);
void format_date_time_parts(u8 pattern, double const* epoch_milliseconds, size_t sample_count, void* context, void (*on_part)(void*, size_t, DOM::RustFFI::DateTimePartKind, size_t));

}
