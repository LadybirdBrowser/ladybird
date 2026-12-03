/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericLexer.h>
#include <AK/TypeCasts.h>
#include <LibFetch/Fetch/Infrastructure/HTTP.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibHTTP/HTTP.h>
#include <LibHTTP/HeaderList.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibJS/Runtime/TypedArray.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOMURL/URLSearchParams.h>
#include <LibWeb/Fetch/Body.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Infra/JSON.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWeb/XHR/FormData.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::Fetch {

extern "C" {
// Called by Bindings/Rust/src/fetch/body.rs.
void web_fetch_consume_body(WebIDL::Promise*, Infrastructure::Body*, u8 type, Infrastructure::Request*, Infrastructure::ResponseView*);
Streams::ReadableStream* web_fetch_body_stream(Infrastructure::Body*);
}

// convertBytesToJSValue is an algorithm that takes a byte sequence and returns a JavaScript value or throws an exception
using ConvertBytesToJSValueCallback = GC::Ref<GC::Function<WebIDL::ExceptionOr<JS::Value>(ByteBuffer bytes)>>;

// https://fetch.spec.whatwg.org/#concept-body-consume-body
static void consume_body(GC::Ref<WebIDL::Promise> promise, GC::Ptr<Infrastructure::Body> body, ConvertBytesToJSValueCallback convert_bytes_to_js_value)
{
    auto& realm = WebIDL::promise_realm(*promise);
    // 1. If object is unusable, then return a promise rejected with a TypeError.
    // NB: An object including the Body interface mixin is said to be unusable if its body is non-null and its body’s
    //     stream is disturbed or locked.
    if (body && (body->stream()->is_disturbed() || body->stream()->is_locked())) {
        WebIDL::reject_promise(promise, JS::TypeError::create(realm, "Body is unusable"sv));
        return;
    }

    // 3. Let errorSteps given error be to reject promise with error.
    // NOTE: `promise` and `realm` is protected by GC::HeapFunction.
    auto error_steps = GC::create_function(GC::Heap::the(), GC::captures(promise, realm), [](auto& promise, auto& realm, JS::Value error) {
        // AD-HOC: An execution context is required for Promise's reject function.
        HTML::TemporaryExecutionContext execution_context { realm };
        WebIDL::reject_promise(promise, error);
    });

    // 4. Let successSteps given a byte sequence data be to resolve promise with the result of running convertBytesToJSValue
    //    with data. If that threw an exception, then run errorSteps with that exception.
    // NOTE: `promise`, `realm` and `object` is protected by GC::HeapFunction.
    auto success_steps = GC::create_function(GC::Heap::the(), GC::captures(promise, realm, convert_bytes_to_js_value), [](auto& promise, auto& realm, auto& convert_bytes_to_js_value, ByteBuffer data) {
        auto& vm = realm.vm();

        // AD-HOC: An execution context is required for Promise's reject function and JSON.parse.
        HTML::TemporaryExecutionContext execution_context { realm };

        auto value_or_error = WebIDL::throw_dom_exception_if_needed(vm, realm, [&]() -> WebIDL::ExceptionOr<JS::Value> {
            return convert_bytes_to_js_value->function()(data);
        });

        if (value_or_error.is_error()) {
            // We can't call error_steps here without moving it into success_steps, causing a double move when we pause error_steps
            // to fully_read, so just reject the promise like error_steps does.
            WebIDL::reject_promise(promise, value_or_error.release_error().value());
            return;
        }

        WebIDL::resolve_promise(promise, value_or_error.release_value());
    });

    // 5. If object’s body is null, then run successSteps with an empty byte sequence.
    if (!body) {
        success_steps->function()(ByteBuffer {});
    }
    // 6. Otherwise, fully read object’s body given successSteps, errorSteps, and object’s relevant global object.
    else {
        body->fully_read(realm, success_steps, error_steps, GC::Ref { realm.global_object() });
    }
}

// https://fetch.spec.whatwg.org/#concept-body-mime-type
static Optional<MimeSniff::MimeType> mime_type_of(RefPtr<Infrastructure::Request> const& request, GC::Ptr<Infrastructure::ResponseView> response)
{
    // Objects including the Body interface mixin need to define an associated MIME type algorithm which takes no arguments and returns failure or a MIME type.
    // A Request object’s MIME type is to return the result of extracting a MIME type from its request’s header list.
    if (request)
        return Infrastructure::extract_mime_type(request->header_list());
    // A Response object’s MIME type is to return the result of extracting a MIME type from its response’s header list.
    return Infrastructure::extract_mime_type(response->header_list());
}

void consume_body(GC::Ref<WebIDL::Promise> promise, GC::Ptr<Infrastructure::Body> body, ConsumeBodyType type, RefPtr<Infrastructure::Request> request, GC::Ptr<Infrastructure::ResponseView> response)
{
    auto& realm = WebIDL::promise_realm(*promise);
    switch (type) {
    // https://fetch.spec.whatwg.org/#dom-body-arraybuffer
    case ConsumeBodyType::ArrayBuffer:
        // The arrayBuffer() method steps are to return the result of running consume body with this and
        // the following step given a byte sequence bytes:
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm), [](auto& realm, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            // return the result of creating an ArrayBuffer from bytes in this’s relevant realm.
            // NOTE: The above method can reject with a RangeError.
            return JS::ArrayBuffer::create(realm, move(bytes));
        }));
        return;
    // https://fetch.spec.whatwg.org/#dom-body-blob
    case ConsumeBodyType::Blob:
        // The blob() method steps are to return the result of running consume body with this and
        // the following step given a byte sequence bytes:
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm, move(request), response), [](auto& realm, auto& request, auto& response, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            // return a Blob whose contents are bytes and whose type attribute is the result of get the MIME type with this.
            // NOTE: If extracting the mime type returns failure, other browsers set it to an empty string - not sure if that's spec'd.
            auto mime_type = mime_type_of(request, response);
            auto mime_type_string = mime_type.has_value() ? mime_type->serialized() : String {};
            auto blob = FileAPI::Blob::create(move(bytes), move(mime_type_string));
            return Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, blob);
        }));
        return;
    // https://fetch.spec.whatwg.org/#dom-body-bytes
    case ConsumeBodyType::Bytes:
        // The bytes() method steps are to return the result of running consume body with this and
        // the following step given a byte sequence bytes:
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm), [](auto& realm, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            // return the result of creating a Uint8Array from bytes in this’s relevant realm.
            // NOTE: The above method can reject with a RangeError.
            auto bytes_length = bytes.size();
            auto array_buffer = JS::ArrayBuffer::create(realm, move(bytes));
            return JS::Uint8Array::create(realm, bytes_length, *array_buffer);
        }));
        return;
    // https://fetch.spec.whatwg.org/#dom-body-formdata
    case ConsumeBodyType::FormData:
        // The formData() method steps are to return the result of running consume body with this and
        // the following steps given a byte sequence bytes:
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm, move(request), response), [](auto& realm, auto& request, auto& response, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            // 1. Let mimeType be the result of get the MIME type with this.
            auto mime_type = mime_type_of(request, response);

            // 2. If mimeType is non-null, then switch on mimeType’s essence and run the corresponding steps:
            if (mime_type.has_value()) {
                // -> "multipart/form-data"
                if (mime_type->essence() == "multipart/form-data"sv) {
                    // 1. Parse bytes, using the value of the `boundary` parameter from mimeType, per the rules set forth in Returning Values from Forms: multipart/form-data. [RFC7578]
                    auto error_or_entry_list = parse_multipart_form_data(bytes, mime_type.value());

                    // 2. If that fails for some reason, then throw a TypeError.
                    if (error_or_entry_list.is_error())
                        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::formatted("Failed to parse multipart form data: {}", error_or_entry_list.release_error().message) };

                    // 3. Return a new FormData object, appending each entry, resulting from the parsing operation, to its entry list.
                    auto form_data = XHR::FormData::create(error_or_entry_list.release_value());
                    return Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, form_data);
                }
                // -> "application/x-www-form-urlencoded"
                if (mime_type->essence() == "application/x-www-form-urlencoded"sv) {
                    // 1. Let entries be the result of parsing bytes.
                    auto entries = DOMURL::url_decode(StringView { bytes });

                    // 2. Return a new FormData object whose entry list is entries.
                    auto form_data = XHR::FormData::create(move(entries));
                    return Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, form_data);
                }
            }

            // 3. Throw a TypeError.
            return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Mime type must be 'multipart/form-data' or 'application/x-www-form-urlencoded'"_utf16 };
        }));
        return;
    // https://fetch.spec.whatwg.org/#dom-body-json
    case ConsumeBodyType::JSON:
        // The json() method steps are to return the result of running consume body with this and parse JSON from bytes.
        // NOTE: The above method can reject with a SyntaxError.
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm), [](auto& realm, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            return Infra::parse_json_bytes_to_javascript_value(realm, bytes);
        }));
        return;
    // https://fetch.spec.whatwg.org/#dom-body-text
    case ConsumeBodyType::Text:
        // The text() method steps are to return the result of running consume body with this and UTF-8 decode.
        consume_body(promise, body, GC::create_function(GC::Heap::the(), GC::captures(realm), [](auto& realm, ByteBuffer bytes) -> WebIDL::ExceptionOr<JS::Value> {
            auto text = MUST(TextCodec::utf8_decode_to_utf16(bytes));
            return JS::PrimitiveString::create(realm.vm(), move(text));
        }));
        return;
    }
    VERIFY_NOT_REACHED();
}

void web_fetch_consume_body(WebIDL::Promise* promise, Infrastructure::Body* body, u8 type, Infrastructure::Request* request, Infrastructure::ResponseView* response)
{
    consume_body(*promise, body, static_cast<ConsumeBodyType>(type), request, response);
}

Streams::ReadableStream* web_fetch_body_stream(Infrastructure::Body* body)
{
    return body->stream().ptr();
}

// https://andreubotella.github.io/multipart-form-data/#parse-a-multipart-form-data-name
static MultipartParsingErrorOr<String> parse_multipart_form_data_name(GenericLexer& lexer)
{
    // 1. Assert: The byte at (position - 1) is 0x22 (").
    VERIFY(lexer.peek(-1) == '"');

    // 2. Let name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x22 ("), given position.
    auto name = lexer.consume_until(is_any_of("\n\r\""sv));

    // 3. If the byte at position is not 0x22 ("), return failure. Otherwise, advance position by 1.
    if (!lexer.consume_specific('"'))
        return MultipartParsingError { MUST(String::formatted("Expected \" at position {}", lexer.tell())) };

    // 4. Replace any occurrence of the following subsequences in name with the given byte:
    //    - "%0A" with 0x0A (LF)
    //    - "%0D" with 0x0D (CR)
    //    - "%22" with 0x22 (")
    StringBuilder builder;
    for (size_t i = 0; i < name.length(); ++i) {
        // Check for subsequences starting with '%'
        if (name[i] == '%' && i + 2 < name.length()) {
            auto subsequence = name.substring_view(i, 3);
            if (subsequence == "%0A"sv) {
                builder.append(0x0A); // Append LF
                i += 2;               // Skip the next two characters
                continue;
            }
            if (subsequence == "%0D"sv) {
                builder.append(0x0D); // Append CR
                i += 2;               // Skip the next two characters
                continue;
            }
            if (subsequence == "%22"sv) {
                builder.append(0x22); // Append "
                i += 2;               // Skip the next two characters
                continue;
            }
        }

        // Append the current character if no substitution was made
        builder.append(name[i]);
    }

    return builder.to_string_without_validation();
}

// https://andreubotella.github.io/multipart-form-data/#parse-multipart-form-data-headers
static MultipartParsingErrorOr<MultiPartFormDataHeader> parse_multipart_form_data_header(GenericLexer& lexer)
{
    // 1. Let name, filename and contentType be null.
    MultiPartFormDataHeader header;

    // 2. While true:
    while (true) {
        // 1. If position points to a sequence of bytes starting with 0x0D 0x0A (CR LF):
        if (lexer.next_is("\r\n"sv)) {
            // 1. If name is null, return failure.
            if (!header.name.has_value())
                return MultipartParsingError { "Missing name parameter in Content-Disposition header"_string };

            // 2. Return name, filename and contentType.
            return header;
        }

        // 2. Let header name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x3A (:), given position.
        auto header_name = lexer.consume_until(is_any_of("\n\r:"sv));

        // 3. Remove any HTTP tab or space bytes from the start or end of header name.
        header_name = header_name.trim(HTTP::HTTP_TAB_OR_SPACE, TrimMode::Both);

        // 4. If header name does not match the field-name token production, return failure.
        if (!HTTP::is_header_name(header_name.bytes()))
            return MultipartParsingError { MUST(String::formatted("Invalid header name {}", header_name)) };

        // 5. If the byte at position is not 0x3A (:), return failure.
        // 6. Advance position by 1.
        if (!lexer.consume_specific(':'))
            return MultipartParsingError { MUST(String::formatted("Expected : at position {}", lexer.tell())) };

        // 7. Collect a sequence of bytes that are HTTP tab or space bytes given position. (Do nothing with those bytes.)
        lexer.ignore_while(HTTP::is_http_tab_or_space);

        // 8. Byte-lowercase header name and switch on the result:
        // -> `content-disposition`
        if (header_name.equals_ignoring_ascii_case("content-disposition"sv)) {
            // 1. Set name and filename to null.
            header.name.clear();
            header.filename.clear();

            // 2. If position does not point to a sequence of bytes starting with `form-data; name="`, return failure.
            // 3. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of bytes matched above).
            if (!lexer.consume_specific("form-data; name=\""sv))
                return MultipartParsingError { MUST(String::formatted("Expected `form-data; name=\"` at position {}", lexer.tell())) };

            // 4. Set name to the result of parsing a multipart/form-data name given input and position, if the result is not failure. Otherwise, return failure.
            auto maybe_name = parse_multipart_form_data_name(lexer);
            if (maybe_name.is_error())
                return maybe_name.release_error();
            header.name = maybe_name.release_value();

            // 5. If position points to a sequence of bytes starting with `; filename="`:
            //     1. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of bytes matched above).
            if (lexer.consume_specific("; filename=\""sv)) {
                // 2. Set filename to the result of parsing a multipart/form-data name given input and position, if the result is not failure. Otherwise, return failure.
                auto maybe_filename = parse_multipart_form_data_name(lexer);
                if (maybe_filename.is_error())
                    return maybe_filename.release_error();
                header.filename = maybe_filename.release_value();
            }
        }
        // -> `content-type`
        else if (header_name.equals_ignoring_ascii_case("content-type"sv)) {
            // 1. Let header value be the result of collecting a sequence of bytes that are not 0x0A (LF) or 0x0D (CR), given position.
            auto header_value = lexer.consume_until(HTTP::is_http_newline);

            // 2. Remove any HTTP tab or space bytes from the end of header value.
            header_value = header_value.trim(HTTP::HTTP_TAB_OR_SPACE, TrimMode::Right);

            // 3. Set contentType to the isomorphic decoding of header value.
            header.content_type = TextCodec::isomorphic_decode(header_value);
        }
        // -> Otherwise
        else {
            // 1. Collect a sequence of bytes that are not 0x0A (LF) or 0x0D (CR), given position. (Do nothing with those bytes.)
            lexer.ignore_until(HTTP::is_http_newline);
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure. Otherwise, advance position by 2 (past the newline).
        if (!lexer.consume_specific("\r\n"sv))
            return MultipartParsingError { MUST(String::formatted("Expected CRLF at position {}", lexer.tell())) };
    }
    return header;
}

// https://andreubotella.github.io/multipart-form-data/#multipart-form-data-parser
MultipartParsingErrorOr<GC::RootVector<XHR::FormDataEntry>> parse_multipart_form_data(StringView input, MimeSniff::MimeType const& mime_type)
{
    // 1. Assert: mimeType’s essence is "multipart/form-data".
    VERIFY(mime_type.essence() == "multipart/form-data"sv);

    // 2. If mimeType’s parameters["boundary"] does not exist, return failure. Otherwise, let boundary be the result of UTF-8 decoding mimeType’s parameters["boundary"].
    auto maybe_boundary = mime_type.parameters().get("boundary"sv);
    if (!maybe_boundary.has_value())
        return MultipartParsingError { "Missing boundary parameter in Content-Type header"_string };
    auto boundary = maybe_boundary.release_value();

    // 3. Let entry list be an empty entry list.
    GC::RootVector<XHR::FormDataEntry> entry_list;

    // 4. Let position be a pointer to a byte in input, initially pointing at the first byte.
    GenericLexer lexer(input);

    auto boundary_with_dashes = MUST(String::formatted("--{}", boundary));

    // 5. While true:
    while (true) {
        // 1. If position points to a sequence of bytes starting with 0x2D 0x2D (`--`) followed by boundary, advance position by 2 + the length of boundary. Otherwise, return failure.
        if (!lexer.consume_specific(boundary_with_dashes))
            return MultipartParsingError { MUST(String::formatted("Expected `--` followed by boundary at position {}", lexer.tell())) };

        // 2. If position points to the sequence of bytes 0x2D 0x2D 0x0D 0x0A (`--` followed by CR LF) followed by the end of input, return entry list.
        // NOTE: We do not require the input to end with CRLF to match the behavior of other browsers. According to RFC 2046, we are to discard any
        //       text after the terminating `--`. See: https://datatracker.ietf.org/doc/html/rfc2046#page-22
        if (lexer.next_is("--"sv))
            return entry_list;

        // 3. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        // 4. Advance position by 2. (This skips past the newline.)
        if (!lexer.consume_specific("\r\n"sv))
            return MultipartParsingError { MUST(String::formatted("Expected CRLF at position {}", lexer.tell())) };

        // 5. Let name, filename and contentType be the result of parsing multipart/form-data headers on input and position, if the result is not failure. Otherwise, return failure.
        auto header = TRY(parse_multipart_form_data_header(lexer));

        // 6. Advance position by 2. (This skips past the empty line that marks the end of the headers.)
        lexer.ignore(2);

        // 7. Let body be the empty byte sequence.
        // 8. Body loop: While position is not past the end of input:
        //      1. Append the code point at position to body.
        //      2. If body ends with boundary:
        //          1. Remove the last 4 + (length of boundary) bytes from body.
        //          2. Decrease position by 4 + (length of boundary).
        //          3. Break out of body loop.
        auto body = lexer.consume_until(boundary_with_dashes.bytes_as_string_view());
        if (lexer.next_is(boundary_with_dashes.bytes_as_string_view())) {
            constexpr size_t trailing_crlf_length = 2;
            if (body.length() >= trailing_crlf_length) {
                body = body.substring_view(0, body.length() - trailing_crlf_length);
                lexer.retreat(trailing_crlf_length);
            }
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure. Otherwise, advance position by 2.
        if (!lexer.consume_specific("\r\n"sv))
            return MultipartParsingError { MUST(String::formatted("Expected CRLF at position {}", lexer.tell())) };

        // 10. If filename is not null:
        Optional<XHR::FormDataEntry::Value> value;
        if (header.filename.has_value()) {
            // 1. If contentType is null, set contentType to "text/plain".
            if (!header.content_type.has_value())
                header.content_type = "text/plain"_string;

            // 2. If contentType is not an ASCII string, set contentType to the empty string.
            if (!header.content_type->is_ascii()) {
                header.content_type = ""_string;
            }

            // 3. Let value be a new File object with name filename, type contentType, and body body.
            auto content_type = header.content_type.release_value();
            value = FileAPI::File::create(body.bytes(), Utf16String::from_utf8(header.filename.release_value()), Utf16String::from_utf8(content_type));
        }
        // 11. Otherwise:
        else {
            // 1. Let value be the UTF-8 decoding without BOM of body.
            value = Utf16String::from_utf8_with_replacement_character(body, Utf16String::WithBOMHandling::No);
        }

        // 12. Assert: name is a scalar value string and value is either a scalar value string or a File object.
        VERIFY(header.name.has_value() && value.has_value());

        // 13. Create an entry with name and value, and append it to entry list.
        entry_list.empend(Utf16String::from_utf8(header.name.release_value()), value.release_value());
    }
}

}
