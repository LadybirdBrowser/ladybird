/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibFetch/Fetch/Infrastructure/HTTP.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibHTTP/HeaderList.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibJS/Runtime/TypedArray.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/Fetch/Body.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/Blob.h>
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

// Defined in Bindings/Rust/src/fetch/body.rs.
XHR::FormData* web_rust_fetch_form_data_from_bytes(JSVM*, bool has_mime_type, ReadonlyBytes mime_type, ReadonlyBytes bytes, size_t* out_error);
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
            // 2. If mimeType is non-null, then switch on mimeType’s essence and run the corresponding steps:
            // 3. Throw a TypeError.
            // NB: Bindings/Rust/src/fetch/body.rs runs these steps.
            auto mime_type = mime_type_of(request, response);
            auto serialized_mime_type = mime_type.has_value() ? mime_type->serialized() : String {};
            size_t error = 0;
            auto* form_data = web_rust_fetch_form_data_from_bytes(JS::HostABI::vm_to_abi(realm.vm()), mime_type.has_value(), serialized_mime_type.bytes(), bytes, &error);
            if (!form_data)
                return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::adopt_raw(error) };
            return Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, GC::Ref { *form_data });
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

}
