/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericLexer.h>
#include <AK/Random.h>
#include <AK/StringBuilder.h>
#include <AK/Utf16StringBuilder.h>
#include <AK/Utf8View.h>
#include <LibJS/HostClassBuilder.h>
#include <LibTextCodec/Decoder.h>
#include <LibTextCodec/Encoder.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/HTML/FormControlInfrastructure.h>
#include <LibWeb/HTML/FormDataEvent.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLDataListElement.h>
#include <LibWeb/HTML/HTMLFormControlsCollection.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RadioButtonGroupRegistry.h>
#include <LibWeb/HTML/RadioNodeList.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWebCommon/Infra/CharacterTypes.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-method
enum class FormMethod : u8 {
    GET = DOM::RustFFI::FORM_METHOD_GET,
    POST = DOM::RustFFI::FORM_METHOD_POST,
    Dialog = DOM::RustFFI::FORM_METHOD_DIALOG,
};

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-enctype
enum class FormEnctype : u8 {
    FormUrlEncoded = DOM::RustFFI::FORM_ENCTYPE_URLENCODED,
    FormData = DOM::RustFFI::FORM_ENCTYPE_FORM_DATA,
    PlainText = DOM::RustFFI::FORM_ENCTYPE_TEXT_PLAIN,
};

extern "C" {

// Called by Bindings/Rust/src/html/html_form_element.rs.
void web_html_form_element_submittable_elements(JSObject* form, void* elements, void (*on_element)(void*, DOM::Element*));

// Defined in Bindings/Rust/src/xhr/exports.rs.
XHR::FormDataEntryABI web_html_create_an_entry(JSVM*, FlatPtr name, FileAPI::Blob* blob, FlatPtr string);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#create-an-entry
XHR::FormDataEntry create_entry(Utf16View name, Variant<GC::Ref<FileAPI::Blob>, Utf16String> const& value)
{
    auto* blob = value.visit([](GC::Ref<FileAPI::Blob> blob) { return blob.ptr(); }, [](Utf16String const&) -> FileAPI::Blob* { return nullptr; });
    auto string = value.visit([](GC::Ref<FileAPI::Blob>) { return Utf16String {}; }, [](Utf16String const& string) { return string; });
    return XHR::form_data_entry_from_abi(web_html_create_an_entry(JS::HostABI::vm_to_abi(JS::VM::the()), Utf16String::from_utf16(name).into_raw(), blob, move(string).into_raw()));
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#face-entry-construction
static void construct_face_entry(GC::Ref<HTMLElement const> form_associated_custom_element, GC::RootVector<XHR::FormDataEntry>& entry_list)
{
    // 1. If element's submission value is a list of entries, then append each item of element's submission value to
    //    entry list, and return.
    // NOTE: In this case, user agent does not refer to the name content attribute value. An implementation of
    //       form-associated custom element is responsible to decide names of entries. They can be the name
    //       content attribute value, they can be strings based on the name content attribute value, or they
    //       can be unrelated to the name content attribute.
    auto const& submission_value = form_associated_custom_element->face_submission_value();
    if (auto const* form_data_entries = submission_value.get_pointer<GC::RootVector<XHR::FormDataEntry>>()) {
        entry_list.extend(*form_data_entries);
        return;
    }

    // 2. If the element does not have a name attribute specified, or its name attribute's value is the empty string, then return.
    if (!form_associated_custom_element->name().has_value() || form_associated_custom_element->name()->is_empty())
        return;

    // 3. If the element's submission value is not null, create an entry with the name attribute value and the submission value, and append it to entry list.
    if (submission_value.has<Empty>())
        return;

    auto name = form_associated_custom_element->name().value();
    auto entry_submission_value = submission_value.visit(
        [](GC::Ref<FileAPI::File> file) -> Variant<GC::Ref<FileAPI::Blob>, Utf16String> {
            return GC::Ref<FileAPI::Blob> { file };
        },
        [](Utf16String const& string) -> Variant<GC::Ref<FileAPI::Blob>, Utf16String> {
            return string;
        },
        [](auto&) -> Variant<GC::Ref<FileAPI::Blob>, Utf16String> {
            // The other types were handled above.
            VERIFY_NOT_REACHED();
        });

    auto entry = create_entry(name.view(), entry_submission_value);
    entry_list.append(entry);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-form-data-set
Optional<GC::RootVector<XHR::FormDataEntry>> construct_entry_list(HTMLFormElement& form, GC::Ptr<HTMLElement> submitter, Optional<Utf16String> encoding)
{
    // 1. If form's constructing entry list is true, then return null.
    if (form_constructing_entry_list(form))
        return OptionalNone {};

    // 2. Set form's constructing entry list to true.
    set_form_constructing_entry_list(form, true);

    // 3. Let controls be a list of all the submittable elements whose form owner is form, in tree order.
    auto controls = form_submittable_elements(form);

    // 4. Let entry list be a new empty entry list.
    GC::RootVector<XHR::FormDataEntry> entry_list;

    // 5. For each element field in controls, in tree order:
    for (auto const& control : controls) {
        auto const& control_as_form_associated_element = as<FormAssociatedElement>(*control);

        // 1. If any of the following is true, then continue:
        // - The field element has a datalist element ancestor.
        if (control->first_ancestor_of_type<HTML::HTMLDataListElement>())
            continue;
        // - The field element is disabled.
        if (control->is_actually_disabled())
            continue;
        // - The field element is a button but it is not submitter.
        if (control_as_form_associated_element.is_button() && control.ptr() != submitter.ptr())
            continue;
        // - The field element is an input element whose type attribute is in the Checkbox state and whose checkedness is false.
        // - The field element is an input element whose type attribute is in the Radio Button state and whose checkedness is false.
        if (auto* input_element = as_if<HTMLInputElement>(*control)) {
            if ((input_element->type_state() == HTMLInputElement::TypeAttributeState::Checkbox || input_element->type_state() == HTMLInputElement::TypeAttributeState::RadioButton) && !input_element->checked())
                continue;
        }

        // 2. If the field element is an input element whose type attribute is in the Image Button state, then:
        if (auto* input_element = as_if<HTML::HTMLInputElement>(*control); input_element && input_element->type_state() == HTMLInputElement::TypeAttributeState::ImageButton) {
            // 1. If the field element is not submitter, then continue.
            if (input_element != submitter.ptr())
                continue;

            // 2. If the field element has a name attribute specified and its value is not the empty string, let name be
            //    that value followed by U+002E (.). Otherwise, let name be the empty string.
            Utf16String name;
            if (auto value = input_element->get_attribute(AttributeNames::name); value.has_value() && !value->is_empty())
                name = Utf16String::formatted("{}.", *value);

            // 3. Let namex be the concatenation of name and U+0078 (x).
            auto name_x = Utf16String::formatted("{}x", name);

            // 4. Let namey be the concatenation of name and U+0079 (y).
            auto name_y = Utf16String::formatted("{}y", name);

            // 5. Let (x, y) be the selected coordinate.
            auto [x, y] = input_element->selected_coordinate();

            // 6. Create an entry with namex and x, and append it to entry list.
            entry_list.append(create_entry(name_x.utf16_view(), Utf16String::number(x)));

            // 7. Create an entry with namey and y, and append it to entry list.
            entry_list.append(create_entry(name_y.utf16_view(), Utf16String::number(y)));

            // 8. Continue.
            continue;
        }

        // 3. If the field is a form-associated custom element, then perform the entry construction algorithm given field and entry list, then continue.
        if (control_as_form_associated_element.form_associated_element_to_html_element().is_form_associated_custom_element()) {
            construct_face_entry(control_as_form_associated_element.form_associated_element_to_html_element(), entry_list);
            continue;
        }

        // 4. If either the field element does not have a name attribute specified, or its name attribute's value is the empty string, then continue.
        if (!control->name().has_value() || control->name()->is_empty())
            continue;

        // 5. Let name be the value of the field element's name attribute.
        auto name = control->name().value();

        // 6. If the field element is a select element, then for each option element in the select element's list of options whose selectedness is true and that is not disabled, create an entry with name and the value of the option element, and append it to entry list.
        if (auto* select_element = as_if<HTMLSelectElement>(*control)) {
            for (auto const& option_element : select_element->list_of_options()) {
                if (option_selectedness(*option_element) && !option_is_disabled(*option_element)) {
                    entry_list.append(create_entry(name.view(), option_value(*option_element)));
                }
            }
        }
        // 7. Otherwise, if the field element is an input element whose type attribute is in the Checkbox state or the Radio Button state, then:
        else if (auto* checkbox_or_radio_element = as_if<HTMLInputElement>(*control); checkbox_or_radio_element && (checkbox_or_radio_element->type_state() == HTMLInputElement::TypeAttributeState::Checkbox || checkbox_or_radio_element->type_state() == HTMLInputElement::TypeAttributeState::RadioButton) && checkbox_or_radio_element->checked()) {
            //  1. If the field element has a value attribute specified, then let value be the value of that attribute; otherwise, let value be the string "on".
            auto value = checkbox_or_radio_element->value();
            if (value.is_empty())
                value = "on"_utf16;

            // 2. Create an entry with name and value, and append it to entry list.
            auto checkbox_or_radio_element_name = checkbox_or_radio_element->name();
            entry_list.append(create_entry(checkbox_or_radio_element_name->view(), value));
        }
        // 8. Otherwise, if the field element is an input element whose type attribute is in the File Upload state, then:
        else if (auto* file_element = as_if<HTMLInputElement>(*control); file_element && file_element->type_state() == HTMLInputElement::TypeAttributeState::FileUpload) {
            // 1. If there are no selected files, then create an entry with name and a new File object with an empty name, application/octet-stream as type, and an empty body, and append it to entry list.
            if (file_element->files()->length() == 0) {
                auto file = FileAPI::File::create({}, {}, "application/octet-stream"_utf16);
                entry_list.append(create_entry(name.view(), Variant<GC::Ref<FileAPI::Blob>, Utf16String> { GC::Ref<FileAPI::Blob> { file } }));
            }
            // 2. Otherwise, for each file in selected files, create an entry with name and a File object representing the file, and append it to entry list.
            else {
                for (size_t i = 0; i < file_element->files()->length(); i++) {
                    auto file = GC::Ref { *file_element->files()->item(i) };
                    entry_list.append(create_entry(name.view(), Variant<GC::Ref<FileAPI::Blob>, Utf16String> { GC::Ref<FileAPI::Blob> { file } }));
                }
            }
        }
        // 9. Otherwise, if the field element is an input element whose type attribute is in the Hidden state and name is an ASCII case-insensitive match for "_charset_":
        else if (auto* hidden_input = as_if<HTMLInputElement>(*control); hidden_input && hidden_input->type_state() == HTMLInputElement::TypeAttributeState::Hidden && name.equals_ignoring_ascii_case(u"_charset_"sv)) {
            // 1. Let charset be the name of encoding if encoding is given, and "UTF-8" otherwise.
            auto charset = encoding.value_or("UTF-8"_utf16);

            // 2. Create an entry with name and charset, and append it to entry list.
            entry_list.append(create_entry(name.view(), charset));
        }
        // 10. Otherwise, create an entry with name and the value of the field element, and append it to entry list.
        else {
            entry_list.append(create_entry(name.view(), control_as_form_associated_element.form_value()));
        }

        // 11. If the element has a dirname attribute, that attribute's value is not the empty string, and the element is an auto-directionality form-associated element:
        if (auto attribute = control->get_attribute(HTML::AttributeNames::dirname); attribute.has_value() && !attribute.value().is_empty() && control->is_auto_directionality_form_associated_element()) {
            // 1. Let dirname be the value of the element's dirname attribute.
            auto dirname = attribute.value();

            // 2. Let dir be the string "ltr" if the directionality of the element is 'ltr', and "rtl" otherwise (i.e., when the directionality of the element is 'rtl').
            Utf16String dir = control->directionality() == DOM::Element::Directionality::Ltr ? "ltr"_utf16 : "rtl"_utf16;

            // 3. Create an entry with dirname and dir, and append it to entry list.
            entry_list.append(create_entry(dirname.utf16_view(), dir));
        }
    }
    // 6. Let form data be a new FormData object associated with entry list.
    auto form_data = XHR::FormData::create(move(entry_list));

    // 7. Fire an event named formdata at form using FormDataEvent, with the formData attribute initialized to form data and the bubbles attribute initialized to true.
    auto form_data_event = create_form_data_event(relevant_realm(form), HTML::EventNames::formdata, { .bubbles = true }, *form_data);
    form.dispatch_event(form_data_event);

    // 8. Set form's constructing entry list to false.
    set_form_constructing_entry_list(form, false);

    // 9. Return a clone of entry list.
    return form_data->entry_list();
}

ErrorOr<Utf16String> normalize_line_breaks(Utf16View value)
{
    // Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF) not
    // preceded by U+000D (CR) by a string consisting of a U+000D (CR) and U+000A (LF).
    Utf16StringBuilder builder { value.length_in_code_units() };
    size_t chunk_start = 0;
    for (size_t i = 0; i < value.length_in_code_units();) {
        auto code_unit = value.code_unit_at(i);
        if (code_unit != '\r' && code_unit != '\n') {
            ++i;
            continue;
        }

        builder.append(value.substring_view(chunk_start, i - chunk_start));
        if ((code_unit == '\r' && (i + 1 == value.length_in_code_units() || value.code_unit_at(i + 1) != '\n')) || code_unit == '\n') {
            builder.append("\r\n"_utf16);
            ++i;
        } else {
            builder.append(value.substring_view(i, 2));
            i += 2;
        }
        chunk_start = i;
    }
    builder.append(value.substring_view(chunk_start));
    return builder.to_string();
}

// https://encoding.spec.whatwg.org/#encode
ErrorOr<ByteBuffer> encode(Utf16View input, StringView encoding)
{
    // 1. Let encoder be the result of getting an encoder from encoding.
    auto encoder = TextCodec::encoder_for(encoding);
    VERIFY(encoder.has_value());

    // 2. Process a queue with encoder, ioQueue, output, and "html".
    auto input_utf8 = TRY(input.to_utf8());
    StringBuilder output;
    TRY(encoder->process(Utf8View { input_utf8 }, [&](ReadonlyBytes bytes) { return output.try_append(bytes); }, [&](u32 code_point) { return output.try_appendff("&#{};", code_point); }));

    // 3. Return output.
    return output.to_byte_buffer();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#multipart/form-data-encoding-algorithm
ErrorOr<SerializedFormData> serialize_to_multipart_form_data(GC::RootVector<XHR::FormDataEntry> const& entry_list, StringView encoding)
{
    // For field names and filenames for file fields, the result of the encoding in the previous bullet point must be
    // escaped by replacing any 0x0A (LF) bytes with the byte sequence `%0A`, 0x0D (CR) with `%0D` and 0x22 (") with `%22`.
    // The user agent must not perform any other escapes.
    auto escape_line_feed_carriage_return_double_quote = [](ReadonlyBytes value) -> ErrorOr<ByteBuffer> {
        StringBuilder builder { value.size() };
        size_t chunk_start = 0;
        for (size_t i = 0; i < value.size(); ++i) {
            auto byte = value[i];
            if (byte != '\r' && byte != '\n' && byte != '"')
                continue;

            TRY(builder.try_append(value.slice(chunk_start, i - chunk_start)));
            switch (byte) {
            case '\r':
                TRY(builder.try_append("%0D"sv));
                break;
            case '\n':
                TRY(builder.try_append("%0A"sv));
                break;
            case '"':
                TRY(builder.try_append("%22"sv));
                break;
            default:
                VERIFY_NOT_REACHED();
            }
            chunk_start = i + 1;
        }
        TRY(builder.try_append(value.slice(chunk_start)));
        return builder.to_byte_buffer();
    };

    // The boundary used by the user agent in generating the return value of this algorithm is the multipart/form-data boundary string.
    auto boundary = Utf16String::formatted("---------------------------{}", get_random<u64>());
    auto boundary_utf8 = boundary.to_utf8();
    StringBuilder builder;
    // 1. For each entry of entry list:
    for (auto const& entry : entry_list) {
        TRY(builder.try_append(TRY(String::formatted("--{}\r\n", boundary_utf8))));

        // Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF) not preceded by U+000D (CR) by a string consisting of a U+000D (CR) and U+000A (LF).
        auto normalized_name = TRY(normalize_line_breaks(entry.name.utf16_view()));
        // Field names, field values for non-file fields, and filenames for file fields, in the generated multipart/form-data
        // resource must be set to the result of encoding the corresponding entry's name or value with encoding, converted to a byte sequence.
        auto encoded_name = TRY(encode(normalized_name.utf16_view(), encoding));
        auto escaped_name = TRY(escape_line_feed_carriage_return_double_quote(encoded_name));
        TRY(builder.try_append("Content-Disposition: form-data; name=\""sv));
        TRY(builder.try_append(escaped_name));
        TRY(builder.try_append('"'));

        TRY(entry.value.visit(
            [&](GC::Ref<FileAPI::File> file) -> ErrorOr<void> {
                auto file_name = file->name();
                auto encoded_filename = TRY(encode(file_name.utf16_view(), encoding));
                auto escaped_filename = TRY(escape_line_feed_carriage_return_double_quote(encoded_filename));
                TRY(builder.try_append("; filename=\""sv));
                TRY(builder.try_append(escaped_filename));
                TRY(builder.try_append("\"\r\n"sv));
                // The parts of the generated multipart/form-data resource that correspond to file fields must have a `Content-Type` header specified.
                // RFC7578: If the contents of a file are to be sent, the file data SHOULD be labeled with an appropriate media type, if known, or
                //          "application/octet-stream".
                if (!file->type().is_empty()) {
                    auto type = file->type().to_utf8();
                    TRY(builder.try_append(TRY(String::formatted("Content-Type: {}\r\n\r\n", type))));
                } else {
                    TRY(builder.try_append("Content-Type: application/octet-stream\r\n\r\n"sv));
                }
                TRY(builder.try_append(file->raw_bytes()));
                TRY(builder.try_append("\r\n"sv));
                return {};
            },
            [&](Utf16String const& string) -> ErrorOr<void> {
                // Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF) not preceded by U+000D (CR) by a string consisting of a U+000D (CR) and U+000A (LF).
                auto normalized_value = TRY(normalize_line_breaks(string.utf16_view()));
                TRY(builder.try_append("\r\n\r\n"sv));
                TRY(builder.try_append(TRY(encode(normalized_value.utf16_view(), encoding))));
                TRY(builder.try_append("\r\n"sv));
                return {};
            }));
    }
    TRY(builder.try_append(TRY(String::formatted("--{}--\r\n", boundary_utf8))));

    // 2. Return the byte sequence resulting from encoding the entry list using the rules described by RFC 7578, Returning Values from Forms: multipart/form-data, given the following conditions: [RFC7578]
    auto serialized_data = TRY(builder.to_byte_buffer());
    return SerializedFormData {
        .boundary = move(boundary),
        .serialized_data = move(serialized_data)
    };
}

static bool has_link_type(Utf16View input, Utf16View link_type)
{
    size_t start = 0;
    for (size_t i = 0; i <= input.length_in_code_units(); ++i) {
        if (i != input.length_in_code_units() && !Infra::is_ascii_whitespace(input.code_unit_at(i)))
            continue;

        if (i > start && input.substring_view(start, i - start).equals_ignoring_ascii_case(link_type))
            return true;
        start = i + 1;
    }
    return false;
}

static void plan_to_navigate_to(HTMLFormElement& form, URL::URL url, DocumentResource post_resource, GC::RootVector<XHR::FormDataEntry> entry_list, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter);

static StringView form_encoding_label_for_byte_serialization(Utf16String const& encoding)
{
    auto standardized_encoding = TextCodec::get_standardized_encoding(encoding);
    VERIFY(standardized_encoding.has_value());
    return TextCodec::get_output_encoding(*standardized_encoding);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#picking-an-encoding-for-the-form
static ErrorOr<Utf16String> pick_an_encoding(HTMLFormElement const& form)
{
    // 1. Let encoding be the document's character encoding.
    auto encoding = form.document().encoding_or_default();

    // 2. If the form element has an accept-charset attribute, set encoding to the return value of running these substeps:
    if (auto maybe_input = form.attribute(AttributeNames::accept_charset); maybe_input.has_value()) {
        // 1. Let input be the value of the form element's accept-charset attribute.
        auto input = maybe_input.release_value();

        // 2. Let candidate encoding labels be the result of splitting input on ASCII whitespace.
        auto is_ascii_whitespace = [](char16_t code_unit) {
            return Infra::is_ascii_whitespace(code_unit);
        };
        Utf16GenericLexer lexer { input };
        Vector<Utf16View> candidate_encoding_labels;
        while (!lexer.is_eof()) {
            lexer.ignore_while(is_ascii_whitespace);
            auto token = lexer.consume_until(is_ascii_whitespace);
            if (!token.is_empty())
                TRY(candidate_encoding_labels.try_append(token));
        }

        // 3. Let candidate encodings be an empty list of character encodings.
        Vector<StringView> candidate_encodings;

        // 4. For each token in candidate encoding labels in turn (in the order in which they were found in input),
        //    get an encoding for the token and, if this does not result in failure, append the encoding to candidate
        //    encodings.
        for (auto const& token : candidate_encoding_labels) {
            auto candidate_encoding = TextCodec::get_standardized_encoding(token);
            if (candidate_encoding.has_value())
                TRY(candidate_encodings.try_append(candidate_encoding.value()));
        }

        // 5. If candidate encodings is empty, return UTF-8.
        if (candidate_encodings.is_empty())
            return "UTF-8"_utf16;

        // 6. Return the first encoding in candidate encodings.
        return Utf16String::from_ascii_without_validation(candidate_encodings.first().bytes());
    }

    // 3. Return the result of getting an output encoding from encoding.
    return Utf16String::from_ascii_without_validation(form_encoding_label_for_byte_serialization(encoding).bytes());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#convert-to-a-list-of-name-value-pairs
static ErrorOr<Vector<DOMURL::QueryParam>> convert_to_list_of_name_value_pairs(GC::RootVector<XHR::FormDataEntry> const& entry_list)
{
    // 1. Let list be an empty list of name-value pairs.
    Vector<DOMURL::QueryParam> list;

    // 2. For each entry of entry list:
    for (auto const& entry : entry_list) {
        // 1. Let name be entry's name, with every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of U+000A (LF)
        //    not preceded by U+000D (CR), replaced by a string consisting of U+000D (CR) and U+000A (LF).
        auto name = TRY(normalize_line_breaks(entry.name.utf16_view()));

        // 2. If entry's value is a File object, then let value be entry's value's name. Otherwise, let value be entry's value.
        Utf16String value;
        entry.value.visit(
            [&value](GC::Ref<FileAPI::File> file) {
                value = file->name();
            },
            [&value](Utf16String const& string) {
                value = string;
            });

        // 3. Replace every occurrence of U+000D (CR) not followed by U+000A (LF), and every occurrence of
        //    U+000A (LF) not preceded by U+000D (CR), in value, by a string consisting of U+000D (CR) and U+000A (LF).
        auto normalized_value = TRY(normalize_line_breaks(value.utf16_view()));

        // 4. Append to list a new name-value pair whose name is name and whose value is value.
        TRY(list.try_append(DOMURL::QueryParam {
            .name = move(name),
            .value = move(normalized_value) }));
    }

    // 3. Return list.
    return list;
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#text/plain-encoding-algorithm
static ErrorOr<Utf16String> plain_text_encode(Vector<DOMURL::QueryParam> const& pairs)
{
    // 1. Let result be the empty string.
    Utf16StringBuilder result;

    // 2. For each pair in pairs:
    for (auto const& pair : pairs) {
        // 1. Append pair's name to result.
        result.append(pair.name.utf16_view());

        // 2. Append a single U+003D EQUALS SIGN character (=) to result.
        result.append_ascii('=');

        // 3. Append pair's value to result.
        result.append(pair.value.utf16_view());

        // 4. Append a U+000D CARRIAGE RETURN (CR) U+000A LINE FEED (LF) character pair to result.
        result.append_ascii("\r\n"sv);
    }

    // 3. Return result.
    return result.to_string();
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-mutate-action
static ErrorOr<void> mutate_action_url(HTMLFormElement& form, URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
    auto pairs = TRY(convert_to_list_of_name_value_pairs(entry_list));

    // 2. Let query be the result of running the application/x-www-form-urlencoded serializer with pairs and encoding.
    auto query = url_encode(pairs, form_encoding_label_for_byte_serialization(encoding));

    // 3. Set parsed action's query component to query.
    parsed_action.set_query(query);

    // 4. Plan to navigate to parsed action.
    plan_to_navigate_to(form, move(parsed_action), Empty {}, move(entry_list), target_navigable, history_handling, user_involvement, submitter);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-body
static ErrorOr<void> submit_as_entity_body(HTMLFormElement& form, URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, FormEnctype encoding_type, Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Assert: method is POST.

    POSTResource::RequestContentType mime_type {};
    Vector<POSTResource::Directive> mime_type_directives;
    ByteBuffer body;

    // 2. Switch on enctype:
    switch (encoding_type) {
    case FormEnctype::FormUrlEncoded: {
        // -> application/x-www-form-urlencoded
        // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
        auto pairs = TRY(convert_to_list_of_name_value_pairs(entry_list));

        // 2. Let body be the result of running the application/x-www-form-urlencoded serializer with pairs and encoding.
        auto query = url_encode(pairs, form_encoding_label_for_byte_serialization(encoding));
        body = TRY(ByteBuffer::copy(query.bytes()));

        // 3. Set body to the result of encoding body.
        // NOTE: `encoding` refers to `UTF-8 encode`, which body already is encoded as because it uses AK::String.

        // 4. Let mimeType be `application/x-www-form-urlencoded`.
        mime_type = POSTResource::RequestContentType::ApplicationXWWWFormUrlencoded;
        break;
    }
    case FormEnctype::FormData: {
        // -> multipart/form-data
        // 1. Let body be the result of running the multipart/form-data encoding algorithm with entry list and encoding.
        auto body_and_mime_type = TRY(serialize_to_multipart_form_data(entry_list, form_encoding_label_for_byte_serialization(encoding)));
        body = move(body_and_mime_type.serialized_data);

        // 2. Let mimeType be the isomorphic encoding of the concatenation of "multipart/form-data; boundary=" and the multipart/form-data
        //    boundary string generated by the multipart/form-data encoding algorithm.
        mime_type = POSTResource::RequestContentType::MultipartFormData;
        mime_type_directives.empend("boundary"_utf16, move(body_and_mime_type.boundary));
        break;
    }
    case FormEnctype::PlainText: {
        // -> text/plain
        // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
        auto pairs = TRY(convert_to_list_of_name_value_pairs(entry_list));

        // 2. Let body be the result of running the text/plain encoding algorithm with pairs.
        auto serialized_body = TRY(plain_text_encode(pairs));

        // 3. Set body to the result of encoding body using encoding.
        body = TRY(encode(serialized_body.utf16_view(), form_encoding_label_for_byte_serialization(encoding)));

        // 4. Let mimeType be `text/plain`.
        mime_type = POSTResource::RequestContentType::TextPlain;
        break;
    }
    default:
        VERIFY_NOT_REACHED();
    }

    // 3. Plan to navigate to parsed action given a POST resource whose request body is body and request content-type is mimeType.
    plan_to_navigate_to(form, parsed_action, POSTResource { .request_body = move(body), .request_content_type = mime_type, .request_content_type_directives = move(mime_type_directives) }, move(entry_list), target_navigable, history_handling, user_involvement, submitter);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-get-action
static void get_action_url(HTMLFormElement& form, URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Plan to navigate to parsed action.
    // Spec Note: entry list is discarded.
    plan_to_navigate_to(form, move(parsed_action), Empty {}, move(entry_list), target_navigable, history_handling, user_involvement, submitter);
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-mailto-headers
static ErrorOr<void> mail_with_headers(HTMLFormElement& form, URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, [[maybe_unused]] Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
    auto pairs = TRY(convert_to_list_of_name_value_pairs(entry_list));

    // 2. Let headers be the result of running the application/x-www-form-urlencoded serializer with pairs and encoding.
    auto headers = url_encode(pairs, form_encoding_label_for_byte_serialization(encoding));

    // 3. Replace occurrences of U+002B PLUS SIGN characters (+) in headers with the string "%20".
    TRY(headers.replace("+"sv, "%20"sv, ReplaceMode::All));

    // 4. Set parsed action's query to headers.
    parsed_action.set_query(headers);

    // 5. Plan to navigate to parsed action.
    plan_to_navigate_to(form, move(parsed_action), Empty {}, move(entry_list), target_navigable, history_handling, user_involvement, submitter);
    return {};
}

static ErrorOr<void> mail_as_body(HTMLFormElement& form, URL::URL parsed_action, GC::RootVector<XHR::FormDataEntry> entry_list, FormEnctype encoding_type, [[maybe_unused]] Utf16String encoding, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
    auto pairs = TRY(convert_to_list_of_name_value_pairs(entry_list));

    String body;

    // 2. Switch on enctype:
    switch (encoding_type) {
    case FormEnctype::PlainText: {
        // -> text/plain
        // 1. Let body be the result of running the text/plain encoding algorithm with pairs.
        auto plain_text_body = TRY(plain_text_encode(pairs));

        // 2. Set body to the result of running UTF-8 percent-encode on body using the default encode set. [URL]
        // NOTE: URL::percent_encode performs the UTF-8 percent-encoding from the UTF-16 input.
        // NOTE: "default encode set" links to "path percent-encode-set": https://url.spec.whatwg.org/#default-encode-set
        body = URL::percent_encode(plain_text_body.utf16_view(), URL::PercentEncodeSet::Path);
        break;
    }
    default:
        // -> Otherwise
        // Let body be the result of running the application/x-www-form-urlencoded serializer with pairs and encoding.
        body = url_encode(pairs, form_encoding_label_for_byte_serialization(encoding));
        break;
    }

    // 3. If parsed action's query is null, then set it to the empty string.
    if (!parsed_action.query().has_value())
        parsed_action.set_query(""sv);

    StringBuilder query_builder;

    query_builder.append(*parsed_action.query());

    // 4. If parsed action's query is not the empty string, then append a single U+0026 AMPERSAND character (&) to it.
    if (!parsed_action.query()->is_empty())
        TRY(query_builder.try_append('&'));

    // 5. Append "body=" to parsed action's query.
    TRY(query_builder.try_append("body="sv));

    // 6. Append body to parsed action's query.
    TRY(query_builder.try_append(body));

    parsed_action.set_query(query_builder.string_view());

    // 7. Plan to navigate to parsed action.
    plan_to_navigate_to(form, move(parsed_action), Empty {}, move(entry_list), target_navigable, history_handling, user_involvement, submitter);
    return {};
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#plan-to-navigate
static void plan_to_navigate_to(HTMLFormElement& form, URL::URL url, DocumentResource post_resource, GC::RootVector<XHR::FormDataEntry> entry_list, GC::Ref<Navigable> target_navigable, NavigationHistoryBehavior history_handling, UserNavigationInvolvement user_involvement, GC::Ref<HTMLElement> submitter)
{
    // 1. Let referrerPolicy be the empty string.
    ReferrerPolicy::ReferrerPolicy referrer_policy = ReferrerPolicy::ReferrerPolicy::EmptyString;

    // 2. If the form element's link types include the noreferrer keyword, then set referrerPolicy to "no-referrer".
    if (has_link_type(form.attribute(HTML::AttributeNames::rel).value_or({}), u"noreferrer"sv))
        referrer_policy = ReferrerPolicy::ReferrerPolicy::NoReferrer;

    // 3. If the form has a non-null planned navigation, remove it from its task queue.
    if (auto planned_navigation = DOM::RustFFI::rust_html_form_planned_navigation(&form)) {
        HTML::main_thread_event_loop().task_queue().remove_tasks_matching([planned_navigation](Task const& task) {
            return task.id() == TaskID { planned_navigation };
        });
    }

    // AD-HOC: Cancel the target navigable's queued javascript: URL navigations so that this navigation takes precedence
    //         over them, as Chrome and Firefox do. See https://github.com/whatwg/html/issues/12120 and
    //         https://github.com/whatwg/html/issues/12607.
    if (url.scheme() != "javascript"sv) {
        if (auto* local_target_navigable = as_if<LocalNavigable>(*target_navigable))
            local_target_navigable->cancel_queued_javascript_url_navigations();
    }

    // 4. Queue an element task on the DOM manipulation task source given the form element and the following steps:
    auto task_id = form.queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(form, url, post_resource, move(static_cast<Vector<XHR::FormDataEntry>&>(entry_list)), target_navigable, history_handling, referrer_policy, user_involvement, submitter), [](auto& self, auto& url, auto& post_resource, auto& entry_list, auto& target_navigable, auto& history_handling, auto& referrer_policy, auto& user_involvement, auto& submitter) {
        // 1. Set the form's planned navigation to null.
        DOM::RustFFI::rust_html_form_set_planned_navigation(&self, 0);

        // 2. Navigate targetNavigable to url using the form element's node document, with historyHandling set to historyHandling,
        //    userInvolvement set to userInvolvement, sourceElement set to submitter, referrerPolicy set to referrerPolicy,
        //    documentResource set to postResource, and formDataEntryList set to entry list.
        MUST(target_navigable->navigate({ .url = url, .source_document = self.document(), .document_resource = post_resource, .response = nullptr, .exceptions_enabled = false, .history_handling = history_handling, .form_data_entry_list = GC::RootVector<XHR::FormDataEntry> { move(entry_list) }, .referrer_policy = referrer_policy, .user_involvement = user_involvement, .source_element = submitter }));
    }));

    // 5. Set the form's planned navigation to the just-queued task.
    DOM::RustFFI::rust_html_form_set_planned_navigation(&form, task_id.value());
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
// NB: libweb_rust takes the steps up to working out the action, see Rust/src/html/form.rs, and these are the remaining
//     ones, which it hands the entry list, the method, the enctype and the encoding it worked out.
static void submit_entry_list(HTMLFormElement& form, GC::Ref<DOM::Document> form_document, HTMLElement& submitter, GC::RootVector<XHR::FormDataEntry> entry_list, Utf16String const& action, FormMethod method, FormEnctype encoding_type, Utf16String encoding, UserNavigationInvolvement user_involvement)
{
    // 14. Let parsed action be the result of encoding-parsing a URL given action, relative to submitter's node document.
    auto parsed_action = submitter.document().encoding_parse_url(action);

    // 15. If parsed action is failure, then return.
    if (!parsed_action.has_value()) {
        dbgln("Failed to submit form: Invalid URL: {}", action);
        return;
    }

    // 16. Let scheme be the scheme of parsed action.
    auto const& scheme = parsed_action->scheme();

    // 17. Let enctype be the submitter element's enctype.
    // NB: The caller passes it as encoding_type.

    // 18. Let formTarget be null.
    Optional<Utf16String> form_target;

    // 19. If the submitter element is a submit button and it has a formtarget attribute, then set formTarget to the
    //     formtarget attribute value.
    if (submitter.is_submit_button()) {
        if (auto formtarget_attribute = submitter.attribute(AttributeNames::formtarget); formtarget_attribute.has_value()) {
            form_target = formtarget_attribute.release_value();
        }
    }

    // 20. Let target be the result of getting an element's target given submitter's form owner and formTarget.
    auto target = form.get_an_elements_target(form_target);

    // 21. Let noopener be the result of getting an element's noopener with form, parsed action, and target.
    auto no_opener = form.get_an_elements_noopener(*parsed_action, target);

    // 22. Let targetNavigable be the first return value of applying the rules for choosing a navigable given target,
    //     form's node navigable, and noopener.
    auto target_navigable = form_document->navigable()->choose_a_navigable(target, no_opener).navigable;

    // 23. If targetNavigable is null, then return.
    if (!target_navigable) {
        dbgln("Failed to submit form: choose_a_browsing_context returning a null browsing context");
        return;
    }

    // 24. Let historyHandling be "auto".
    auto history_handling = NavigationHistoryBehavior::Auto;

    // 25. If form document equals targetNavigable's active document, and form document has not yet completely loaded,
    //     then set historyHandling to "replace".
    if (target_navigable->active_document_is(*form_document) && !form_document->is_completely_loaded())
        history_handling = NavigationHistoryBehavior::Replace;

    // 25. Select the appropriate row in the table below based on scheme as given by the first cell of each row.
    //     Then, select the appropriate cell on that row based on method as given in the first cell of each column.
    //     Then, jump to the steps named in that cell and defined below the table.

    //            | GET               | POST
    // ------------------------------------------------------
    // http       | Mutate action URL | Submit as entity body
    // https      | Mutate action URL | Submit as entity body
    // ftp        | Get action URL    | Get action URL
    // javascript | Get action URL    | Get action URL
    // data       | Mutate action URL | Get action URL
    // mailto     | Mail with headers | Mail as body

    // If scheme is not one of those listed in this table, then the behavior is not defined by this specification.
    // User agents should, in the absence of another specification defining this, act in a manner analogous to that defined
    // in this specification for similar schemes.

    // AD-HOC: In accordance with the above paragraph, we implement file:// submission URLs the same as data: URLs.

    // This should have been handled above.
    VERIFY(method != FormMethod::Dialog);

    if (scheme.is_one_of("http"sv, "https"sv)) {
        if (method == FormMethod::GET)
            MUST(mutate_action_url(form, parsed_action.release_value(), move(entry_list), move(encoding), *target_navigable, history_handling, user_involvement, submitter));
        else
            MUST(submit_as_entity_body(form, parsed_action.release_value(), move(entry_list), encoding_type, move(encoding), *target_navigable, history_handling, user_involvement, submitter));
    } else if (scheme.is_one_of("ftp"sv, "javascript"sv)) {
        get_action_url(form, parsed_action.release_value(), move(entry_list), *target_navigable, history_handling, user_involvement, submitter);
    } else if (scheme.is_one_of("data"sv, "file"sv)) {
        if (method == FormMethod::GET)
            MUST(mutate_action_url(form, parsed_action.release_value(), move(entry_list), move(encoding), *target_navigable, history_handling, user_involvement, submitter));
        else
            get_action_url(form, parsed_action.release_value(), move(entry_list), *target_navigable, history_handling, user_involvement, submitter);
    } else if (scheme == "mailto"sv) {
        if (method == FormMethod::GET)
            MUST(mail_with_headers(form, parsed_action.release_value(), move(entry_list), move(encoding), *target_navigable, history_handling, user_involvement, submitter));
        else
            MUST(mail_as_body(form, parsed_action.release_value(), move(entry_list), encoding_type, move(encoding), *target_navigable, history_handling, user_involvement, submitter));
    } else {
        dbgln("Failed to submit form: Unknown scheme: {}", scheme);
        return;
    }
}

void submit_entry_list(DOM::Node& form, DOM::Node& form_document, DOM::Node& submitter, void* entry_list, size_t action, u8 method, u8 encoding_type, size_t encoding, u8 user_involvement)
{
    auto list = adopt_own(*static_cast<GC::RootVector<XHR::FormDataEntry>*>(entry_list));
    submit_entry_list(as<HTMLFormElement>(form), as<DOM::Document>(form_document), as<HTMLElement>(submitter), move(*list), Utf16String::from_raw(action), static_cast<FormMethod>(method), static_cast<FormEnctype>(encoding_type), Utf16String::from_raw(encoding), static_cast<UserNavigationInvolvement>(user_involvement));
}

void* construct_entry_list_for_submission(DOM::Node& form, DOM::Node& submitter, size_t encoding)
{
    auto entry_list = construct_entry_list(as<HTMLFormElement>(form), as<HTMLElement>(submitter), Utf16String::from_raw(encoding));
    if (!entry_list.has_value())
        return nullptr;
    return new GC::RootVector<XHR::FormDataEntry>(entry_list.release_value());
}

void discard_entry_list(void* entry_list)
{
    delete static_cast<GC::RootVector<XHR::FormDataEntry>*>(entry_list);
}

Utf16String pick_an_encoding_for_the_form(HTMLFormElement const& form)
{
    return MUST(pick_an_encoding(form));
}

RadioButtonGroupRegistry& ensure_radio_button_group_registry(HTMLFormElement& form)
{
    if (auto* registry = DOM::RustFFI::rust_html_form_radio_button_group_registry(&form))
        return *static_cast<RadioButtonGroupRegistry*>(registry);
    auto registry = GC::Heap::the().allocate<RadioButtonGroupRegistry>();
    DOM::RustFFI::rust_html_form_set_radio_button_group_registry(&form, registry.ptr());
    return *registry;
}

// https://html.spec.whatwg.org/multipage/forms.html#category-submit
GC::RootVector<GC::Ref<DOM::Element>> form_submittable_elements(HTMLFormElement const& form)
{
    GC::RootVector<GC::Ref<DOM::Element>> submittable_elements;
    for (auto const& node : form_associated_elements_in_tree_order(form)) {
        auto& element = as<HTMLElement>(*node);
        if (element.is_submittable())
            submittable_elements.append(element);
    }
    return submittable_elements;
}

bool form_has_invalid_associated_element(HTMLFormElement const& form)
{
    for (auto const& node : form_associated_elements_in_tree_order(form)) {
        auto const& element = as<HTMLElement>(*node);
        if (element.is_candidate_for_constraint_validation() && !element.satisfies_its_constraints())
            return true;
    }
    return false;
}

// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
// NB: libweb_rust finds the candidates and keeps the past names map, see Rust/src/html/form.rs, and this builds the live
//     RadioNodeList of step 4 where there is more than one.
Variant<Empty, GC::Ref<DOM::Node>, GC::Ref<RadioNodeList>> form_named_item_or_radio_node_list(HTMLFormElement const& form, Utf16FlyString const& name)
{
    u8 many = 0;
    if (auto const* node = DOM::RustFFI::rust_html_form_named_item(&form, name.raw_identity(), &many))
        return GC::Ref { const_cast<DOM::Node&>(*node) };
    if (!many)
        return Empty {};
    bool images = many == 2;
    auto& root = as<DOM::ParentNode>(const_cast<HTMLFormElement&>(form).root());
    auto filter = GC::create_function(GC::Heap::the(), GC::captures(form, name, images), [](HTMLFormElement const& form, Utf16FlyString const& name, bool images, DOM::Node const& node) {
        return DOM::RustFFI::rust_html_form_is_named_item_candidate(&form, &node, name.raw_identity(), images);
    });
    if (images)
        return RadioNodeList::create(root, DOM::LiveNodeList::Scope::Descendants, filter);
    return RadioNodeList::create(root, DOM::LiveNodeList::Scope::Descendants, filter, DOM::LiveNodeList::Kind::FormControls);
}

GC::Ref<HTMLFormControlsCollection> create_form_controls_collection(HTMLFormElement& form)
{
    // The elements IDL attribute must return an HTMLFormControlsCollection rooted at the form element's root, whose
    // filter matches listed elements whose form owner is the form element, with the exception of input elements whose
    // type attribute is in the Image Button state, which must, for historical reasons, be excluded from this particular
    // collection.
    auto& root = as<DOM::ParentNode>(form.root());
    return HTMLFormControlsCollection::create(root, DOM::HTMLCollection::Scope::Descendants, form, GC::create_function(GC::Heap::the(), GC::captures(form), [](HTMLFormElement const& form, DOM::Element const& element) {
        return DOM::RustFFI::rust_html_form_is_form_control(&form, &element);
    }));
}

void web_html_form_element_submittable_elements(JSObject* form, void* elements, void (*on_element)(void*, DOM::Element*))
{
    auto& form_element = as<HTMLFormElement>(*Bindings::wrappable_impl_from(JS::HostABI::object_from_abi(form)));
    for (auto& element : form_submittable_elements(form_element))
        on_element(elements, element.ptr());
}

}
