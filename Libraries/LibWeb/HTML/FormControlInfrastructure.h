/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibWeb/XHR/FormData.h>

namespace Web::HTML {

struct SerializedFormData {
    Utf16String boundary;
    ByteBuffer serialized_data;
};

XHR::FormDataEntry create_entry(Utf16View name, Variant<GC::Ref<FileAPI::Blob>, Utf16String> const& value);
Optional<GC::RootVector<XHR::FormDataEntry>> construct_entry_list(HTMLFormElement&, GC::Ptr<HTMLElement> submitter = nullptr, Optional<Utf16String> encoding = {});
ErrorOr<Utf16String> normalize_line_breaks(Utf16View value);
ErrorOr<ByteBuffer> encode(Utf16View input, StringView encoding);
ErrorOr<SerializedFormData> serialize_to_multipart_form_data(GC::RootVector<XHR::FormDataEntry> const& entry_list, StringView encoding = "UTF-8"sv);

// NB: The steps of form submission that libweb_rust has C++ take, see Rust/src/html/form.rs.
void* construct_entry_list_for_submission(DOM::Node& form, DOM::Node& submitter, size_t encoding);
void submit_entry_list(DOM::Node& form, DOM::Node& form_document, DOM::Node& submitter, void* entry_list, size_t action, u8 method, u8 encoding_type, size_t encoding, u8 user_involvement);
void discard_entry_list(void* entry_list);
Utf16String pick_an_encoding_for_the_form(HTMLFormElement const&);
GC::Ref<HTMLFormControlsCollection> create_form_controls_collection(HTMLFormElement&);

}
