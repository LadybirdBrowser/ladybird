/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StructuredSerializeTestHelpers.h"

#include <AK/NumericLimits.h>
#include <AK/Utf16FlyString.h>
#include <LibJS/Forward.h>
#include <LibWeb/Crypto/CryptoKeySerializationTags.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/Geometry/DOMMatrix.h>
#include <LibWeb/Geometry/DOMMatrixReadOnly.h>
#include <LibWeb/Geometry/DOMPointReadOnly.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/Geometry/DOMRectReadOnly.h>
#include <LibWeb/HTML/ImageBitmap.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/QuotaExceededError.h>

using Web::Crypto::HandleTag;
using Web::Crypto::KeyAlgorithmTag;

TEST_CASE(serializable_objects_round_trip_through_storage)
{
    (void)test_settings();
    {
        auto point = Web::Geometry::DOMPoint::create(1.5, -2.5, 3.25, 4.75);

        auto value = MUST(storage_deserialize(storage_serialize(point)));
        (void)unwrap_wrappable<Web::Geometry::DOMPoint>(value);
        EXPECT_EQ(number_property(value, "x"sv), 1.5);
        EXPECT_EQ(number_property(value, "y"sv), -2.5);
        EXPECT_EQ(number_property(value, "z"sv), 3.25);
        EXPECT_EQ(number_property(value, "w"sv), 4.75);
    }

    {
        auto blob = Web::FileAPI::Blob::create(MUST(ByteBuffer::copy("hello"sv.bytes())), "text/plain"_utf16);

        auto value = MUST(storage_deserialize(storage_serialize(blob)));
        auto& decoded = unwrap_wrappable<Web::FileAPI::Blob>(value);
        EXPECT_EQ(decoded.type(), "text/plain"_utf16);
        EXPECT_EQ(decoded.raw_bytes(), "hello"sv.bytes());
    }
}

TEST_CASE(storage_round_trips_serializable_with_nested_sub_value_before_more_fields)
{
    (void)test_settings();
    // Nested sub-values must not trigger the outer full-consumption check.
    auto point = Web::Geometry::DOMPoint::create(7.0);
    auto point_body = serialized_object_body(point);

    Vector<u8> quad_body;
    for (size_t i = 0; i < 4; ++i)
        quad_body.append(point_body.data(), point_body.size());

    auto value = MUST(storage_deserialize(serializable_storage_record("DOMQuad"sv, 1, quad_body)));
    EXPECT(value.is_object());
}

TEST_CASE(crypto_key_storage_record_round_trips)
{
    // Exercise the HKDF raw-bytes CryptoKey shape seen in the wild.
    Array<u8, 32> handle_bytes;
    for (size_t i = 0; i < handle_bytes.size(); ++i)
        handle_bytes[i] = static_cast<u8>(i);
    ReadonlyBytes handle { handle_bytes.data(), handle_bytes.size() };

    auto value = MUST(principal_storage_deserialize(crypto_key_secret_record(handle, handle.size())));
    expect_utf16_equals(string_property(value, "type"sv), "secret"_utf16);
    EXPECT_EQ(property_of(value, "extractable"sv).as_bool(), false);
    expect_utf16_equals(string_property(property_of(value, "algorithm"sv), "name"sv), "HKDF"_utf16);
    auto usages = property_of(value, "usages"sv);
    EXPECT_EQ(number_property(usages, "length"sv), 1.0);
    expect_utf16_equals(string_property(usages, "0"sv), "deriveKey"_utf16);
    EXPECT_EQ(storage_serialize(value).data.span(), crypto_key_secret_record(handle, handle.size()).data.span());
}

TEST_CASE(value_tag_primitives_round_trip)
{
    auto decode = [](Vector<u8> const& value) { return MUST(storage_deserialize(storage_record_with_value(value))); };

    EXPECT(decode({ to_underlying(ValueTag::UndefinedPrimitive) }).is_undefined());
    EXPECT(decode({ to_underlying(ValueTag::NullPrimitive) }).is_null());

    {
        auto value = decode({ to_underlying(ValueTag::BooleanPrimitive), 1 });
        EXPECT_EQ(value.as_bool(), true);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::NumberPrimitive) };
        append_little_endian_double(value, 13.5);
        auto decoded = decode(value);
        EXPECT_EQ(decoded.as_double(), 13.5);
    }
    {
        for (i32 number : { 0, 1, -1, NumericLimits<i32>::max(), NumericLimits<i32>::min() }) {
            Vector<u8> value { to_underlying(ValueTag::Int32Primitive) };
            append_storage_signed_leb128(value, number);
            auto decoded = decode(value);
            EXPECT(decoded.boolean("v => typeof v === \"number\" && Object.is(v | 0, v)"sv));
            EXPECT_EQ(decoded.as_double(), number);
        }
    }
    {
        Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
        append_storage_ascii_utf16(value, "hi"sv);
        auto decoded = decode(value);
        EXPECT(decoded.is_string());
        auto const& string = decoded.as_string();
        expect_utf16_equals(string, "hi"_utf16);
        EXPECT(string.utf16_view().has_ascii_storage());
    }
    {
        Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
        Array<u16, 3> code_units { 0x00E9, 0xD83E, 0xDDAC };
        append_storage_utf16(value, code_units);
        auto decoded = decode(value);
        EXPECT(decoded.is_string());
        Array<char16_t, 3> expected_units { 0x00E9, 0xD83E, 0xDDAC };
        auto const& string = decoded.as_string();
        expect_utf16_equals(string, Utf16String::from_utf16({ expected_units.data(), expected_units.size() }));
        EXPECT(!string.utf16_view().has_ascii_storage());
    }
    {
        Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
        Array<u16, 1> code_units { 0xD800 };
        append_storage_utf16(value, code_units);
        auto decoded = decode(value);
        EXPECT(decoded.is_string());
        EXPECT_EQ(decoded.as_string().length_in_code_units(), 1u);
        EXPECT_EQ(decoded.as_string().code_unit_at(0), 0xD800u);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::BigIntPrimitive) };
        Array<u8, 14> big_integer { 0x00, 0x01, 0x8E, 0xE9, 0x0F, 0xF6, 0xC3, 0x73, 0xE0, 0xEE, 0x4E, 0x3F, 0x0A, 0xD2 };
        append_storage_leb128(value, big_integer.size());
        value.append(big_integer.data(), big_integer.size());
        auto decoded = decode(value);
        EXPECT(decoded.boolean("v => typeof v === \"bigint\""sv));
        EXPECT_EQ(decoded.string("v => v.toString()"sv), "123456789012345678901234567890"_utf16);
    }
}

TEST_CASE(value_tag_wrapper_objects_round_trip)
{
    auto decode = [](Vector<u8> const& value) { return MUST(storage_deserialize(storage_record_with_value(value))); };

    {
        auto decoded = decode({ to_underlying(ValueTag::BooleanObject), 1 });
        EXPECT(decoded.boolean("v => v instanceof Boolean && v.valueOf() === true"sv));
    }
    {
        Vector<u8> value { to_underlying(ValueTag::NumberObject) };
        append_little_endian_double(value, 2.5);
        EXPECT(decode(value).boolean("v => v instanceof Number && v.valueOf() === 2.5"sv));
    }
    {
        Vector<u8> value { to_underlying(ValueTag::StringObject) };
        append_storage_ascii_utf16(value, "wrap"sv);
        auto decoded = decode(value);
        EXPECT(decoded.boolean("v => v instanceof String"sv));
        expect_utf16_equals(decoded.string("v => v.valueOf()"sv), "wrap"_utf16);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::BigIntObject) };
        Array<u8, 3> big_integer { 0x00, 0x03, 0xE7 }; // +999
        append_storage_leb128(value, big_integer.size());
        value.append(big_integer.data(), big_integer.size());
        auto decoded = decode(value);
        EXPECT(decoded.boolean("v => typeof v === \"object\" && typeof v.valueOf() === \"bigint\""sv));
        EXPECT_EQ(decoded.string("v => v.valueOf().toString()"sv), "999"_utf16);
    }
}

TEST_CASE(value_tag_date_and_regexp_round_trip)
{
    auto decode = [](Vector<u8> const& value) { return MUST(storage_deserialize(storage_record_with_value(value))); };

    {
        Vector<u8> value { to_underlying(ValueTag::DateObject) };
        append_little_endian_double(value, 1704067200000.0);
        auto decoded = decode(value);
        EXPECT(decoded.boolean("v => v instanceof Date"sv));
        EXPECT_EQ(decoded.number("v => v.getTime()"sv), 1704067200000.0);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::RegExpObject) };
        append_storage_ascii_utf16(value, "ab"sv);
        append_storage_ascii_utf16(value, "gi"sv);
        auto regexp = decode(value);
        EXPECT(regexp.boolean("v => v instanceof RegExp"sv));
        expect_utf16_equals(regexp.string("v => v.source"sv), "ab"_utf16);
        expect_utf16_equals(regexp.string("v => v.flags"sv), "gi"_utf16);
    }
}

TEST_CASE(value_tag_map_and_set_round_trip)
{
    {
        Vector<u8> value { to_underlying(ValueTag::MapObject) };
        append_storage_leb128(value, 1); // entry count
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 1.0);
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 2.0);
        auto map = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(map.boolean("v => v instanceof Map"sv));
        EXPECT_EQ(map.number("v => v.size"sv), 1);
        EXPECT(map.boolean("v => { let [[key, value]] = v; return key === 1 && value === 2; }"sv));
    }
    {
        Vector<u8> value { to_underlying(ValueTag::SetObject) };
        append_storage_leb128(value, 2); // entry count
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 7.0);
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 8.0);
        auto set = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(set.boolean("v => v instanceof Set"sv));
        EXPECT_EQ(set.number("v => v.size"sv), 2);
        EXPECT(set.boolean("v => { let [first, second] = v; return first === 7 && second === 8; }"sv));
    }
}

TEST_CASE(value_tag_array_and_object_round_trip)
{
    {
        Vector<u8> value { to_underlying(ValueTag::ArrayObject) };
        append_storage_leb128(value, 2); // array length
        // Property values precede their keys; EndObject terminates the list.
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 10.0);
        append_storage_ascii_utf16(value, "0"sv);
        value.append(to_underlying(ValueTag::StringPrimitive));
        append_storage_ascii_utf16(value, "x"sv);
        append_storage_ascii_utf16(value, "1"sv);
        value.append(to_underlying(ValueTag::EndObject));
        auto object = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(object.boolean("v => Array.isArray(v)"sv));
        EXPECT_EQ(object.number("v => v[0]"sv), 10.0);
        expect_utf16_equals(object.string("v => v[1]"sv), "x"_utf16);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::Object) };
        value.append(to_underlying(ValueTag::NumberPrimitive));
        append_little_endian_double(value, 42.0);
        append_storage_ascii_utf16(value, "answer"sv);
        value.append(to_underlying(ValueTag::EndObject));
        auto object = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT_EQ(number_property(object, "answer"sv), 42.0);
    }
}

TEST_CASE(value_tag_object_reference_aliases_prior_object)
{
    // The second slot must alias the object created for the first slot.
    Vector<u8> value { to_underlying(ValueTag::ArrayObject) };
    append_storage_leb128(value, 2); // array length
    value.append(to_underlying(ValueTag::Object));
    value.append(to_underlying(ValueTag::EndObject));
    append_storage_ascii_utf16(value, "0"sv);
    value.append(to_underlying(ValueTag::ObjectReference));
    append_storage_leb128(value, 1);
    append_storage_ascii_utf16(value, "1"sv);
    value.append(to_underlying(ValueTag::EndObject));

    auto object = MUST(storage_deserialize(storage_record_with_value(value)));
    EXPECT(object.boolean("v => Array.isArray(v)"sv));
    EXPECT(object.boolean("v => typeof v[0] === \"object\" && v[0] !== null"sv));
    EXPECT(object.boolean("v => typeof v[1] === \"object\" && v[1] !== null"sv));
    EXPECT(object.boolean("v => v[0] === v[1]"sv));
}

TEST_CASE(value_tag_error_objects_round_trip)
{
    auto decode_error = [](StringView type_name, StringView message) {
        Vector<u8> value { to_underlying(ValueTag::ErrorObject) };
        append_storage_string(value, type_name);
        value.append(1); // Optional message: present
        append_storage_ascii_utf16(value, message);
        value.append(0); // Optional cause: absent
        return MUST(storage_deserialize(storage_record_with_value(value)));
    };

    EXPECT(decode_error("EvalError"sv, "m"sv).boolean("v => v instanceof EvalError"sv));
    EXPECT(decode_error("InternalError"sv, "m"sv).boolean("v => v instanceof InternalError"sv));
    EXPECT(decode_error("RangeError"sv, "m"sv).boolean("v => v instanceof RangeError"sv));
    EXPECT(decode_error("ReferenceError"sv, "m"sv).boolean("v => v instanceof ReferenceError"sv));
    EXPECT(decode_error("SyntaxError"sv, "m"sv).boolean("v => v instanceof SyntaxError"sv));
    EXPECT(decode_error("TypeError"sv, "m"sv).boolean("v => v instanceof TypeError"sv));
    EXPECT(decode_error("URIError"sv, "m"sv).boolean("v => v instanceof URIError"sv));

    auto base = decode_error("Error"sv, "boom"sv);
    EXPECT(base.boolean("v => v instanceof Error"sv));
    expect_utf16_equals(string_property(base, "name"sv), "Error"_utf16);
    expect_utf16_equals(string_property(base, "message"sv), "boom"_utf16);
}

TEST_CASE(value_tag_array_buffers_round_trip)
{
    Array<u8, 4> contents { 0xde, 0xad, 0xbe, 0xef };
    {
        Vector<u8> value { to_underlying(ValueTag::ArrayBuffer) };
        append_storage_leb128(value, contents.size());
        value.append(contents.data(), contents.size());
        auto buffer = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(buffer.boolean("v => v instanceof ArrayBuffer && !v.resizable"sv));
        EXPECT_EQ(number_property(buffer, "byteLength"sv), 4u);
        expect_utf16_equals(buffer.string("v => Array.from(new Uint8Array(v)).join()"sv), "222,173,190,239"_utf16);
    }
    {
        Vector<u8> value { to_underlying(ValueTag::ResizeableArrayBuffer) };
        append_storage_leb128(value, contents.size());
        value.append(contents.data(), contents.size());
        append_storage_leb128(value, 8); // max byte length
        auto buffer = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(buffer.boolean("v => v instanceof ArrayBuffer && v.resizable"sv));
        EXPECT_EQ(number_property(buffer, "byteLength"sv), 4u);
        EXPECT_EQ(number_property(buffer, "maxByteLength"sv), 8u);
        expect_utf16_equals(buffer.string("v => Array.from(new Uint8Array(v)).join()"sv), "222,173,190,239"_utf16);
    }
}

TEST_CASE(value_tag_array_buffer_views_round_trip)
{
    {
        Vector<u8> backing;
        append_little_endian_double(backing, 1.5);
        append_little_endian_double(backing, 2.5);
        Vector<u8> value;
        append_array_buffer_view_value(value, "Float64Array"sv, BackingBuffer::Fixed, backing, 16u, 0u, 2u);
        auto decoded = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(decoded.boolean("v => v instanceof Float64Array"sv));
        EXPECT_EQ(number_property(decoded, "byteOffset"sv), 0u);
        EXPECT_EQ(number_property(decoded, "length"sv), 2u);
        EXPECT_EQ(number_property(decoded, "byteLength"sv), 16u);
        EXPECT_EQ(decoded.number("v => v[0]"sv), 1.5);
        EXPECT_EQ(decoded.number("v => v[1]"sv), 2.5);
    }
    {
        Vector<u8> backing;
        backing.resize(8);
        Vector<u8> value;
        append_array_buffer_view_value(value, "DataView"sv, BackingBuffer::Fixed, backing, 8u, 0u);
        auto data_view = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(data_view.boolean("v => v instanceof DataView"sv));
        EXPECT_EQ(number_property(data_view, "byteOffset"sv), 0u);
        EXPECT_EQ(number_property(data_view, "byteLength"sv), 8u);
    }
}

TEST_CASE(geometry_serializables_round_trip)
{
    Vector<u8> point_body;
    append_little_endian_double(point_body, 1.5);
    append_little_endian_double(point_body, -2.5);
    append_little_endian_double(point_body, 3.5);
    append_little_endian_double(point_body, -4.5);

    {
        auto point = MUST(storage_deserialize(serializable_storage_record("DOMPointReadOnly"sv, 1, point_body)));
        (void)unwrap_wrappable<Web::Geometry::DOMPointReadOnly>(point);
        EXPECT_EQ(number_property(point, "x"sv), 1.5);
        EXPECT_EQ(number_property(point, "y"sv), -2.5);
        EXPECT_EQ(number_property(point, "z"sv), 3.5);
        EXPECT_EQ(number_property(point, "w"sv), -4.5);
    }
    {
        auto point = MUST(storage_deserialize(serializable_storage_record("DOMPoint"sv, 1, point_body)));
        (void)unwrap_wrappable<Web::Geometry::DOMPoint>(point);
        EXPECT_EQ(number_property(point, "x"sv), 1.5);
        EXPECT_EQ(number_property(point, "w"sv), -4.5);
    }

    Vector<u8> rect_body;
    append_little_endian_double(rect_body, 10.0);
    append_little_endian_double(rect_body, 20.0);
    append_little_endian_double(rect_body, 30.0);
    append_little_endian_double(rect_body, 40.0);

    {
        auto rect = MUST(storage_deserialize(serializable_storage_record("DOMRectReadOnly"sv, 1, rect_body)));
        (void)unwrap_wrappable<Web::Geometry::DOMRectReadOnly>(rect);
        EXPECT_EQ(number_property(rect, "x"sv), 10.0);
        EXPECT_EQ(number_property(rect, "y"sv), 20.0);
        EXPECT_EQ(number_property(rect, "width"sv), 30.0);
        EXPECT_EQ(number_property(rect, "height"sv), 40.0);
    }
    {
        auto rect = MUST(storage_deserialize(serializable_storage_record("DOMRect"sv, 1, rect_body)));
        (void)unwrap_wrappable<Web::Geometry::DOMRect>(rect);
        EXPECT_EQ(number_property(rect, "width"sv), 30.0);
        EXPECT_EQ(number_property(rect, "height"sv), 40.0);
    }

    {
        Vector<u8> body;
        body.append(1);
        for (double element : { 1.0, 2.0, 3.0, 4.0, 5.0, 6.0 })
            append_little_endian_double(body, element);
        auto matrix = MUST(storage_deserialize(serializable_storage_record("DOMMatrixReadOnly"sv, 1, body)));
        EXPECT(unwrap_wrappable<Web::Geometry::DOMMatrixReadOnly>(matrix).is2d());
        EXPECT_EQ(number_property(matrix, "m11"sv), 1.0);
        EXPECT_EQ(number_property(matrix, "m22"sv), 4.0);
        EXPECT_EQ(number_property(matrix, "m42"sv), 6.0);
    }
    {
        Vector<u8> body;
        body.append(0);
        for (int i = 1; i <= 16; ++i)
            append_little_endian_double(body, static_cast<double>(i));
        auto matrix = MUST(storage_deserialize(serializable_storage_record("DOMMatrix"sv, 1, body)));
        EXPECT(!unwrap_wrappable<Web::Geometry::DOMMatrix>(matrix).is2d());
        EXPECT_EQ(number_property(matrix, "m11"sv), 1.0);
        EXPECT_EQ(number_property(matrix, "m22"sv), 6.0);
        EXPECT_EQ(number_property(matrix, "m44"sv), 16.0);
    }
    {
        Vector<u8> body;
        for (int k = 0; k < 4; ++k) {
            Vector<u8> nested_point;
            append_little_endian_double(nested_point, (k * 4) + 1.0);
            append_little_endian_double(nested_point, (k * 4) + 2.0);
            append_little_endian_double(nested_point, (k * 4) + 3.0);
            append_little_endian_double(nested_point, (k * 4) + 4.0);
            frozen_serializable_value(body, "DOMPoint"sv, 1, nested_point);
        }
        auto quad = MUST(storage_deserialize(serializable_storage_record("DOMQuad"sv, 1, body)));
        EXPECT_EQ(number_property(property_of(quad, "p1"sv), "x"sv), 1.0);
        EXPECT_EQ(number_property(property_of(quad, "p2"sv), "x"sv), 5.0);
        EXPECT_EQ(number_property(property_of(quad, "p4"sv), "w"sv), 16.0);
    }
}

TEST_CASE(file_api_serializables_round_trip)
{
    {
        Vector<u8> body;
        append_storage_string(body, "text/plain"sv);
        append_storage_bytes(body, "hello"sv.bytes()); // ByteBuffer body
        auto& blob = unwrap_wrappable<Web::FileAPI::Blob>(MUST(storage_deserialize(serializable_storage_record("Blob"sv, 1, body))));
        EXPECT_EQ(blob.type(), "text/plain"_string);
        EXPECT_EQ(blob.raw_bytes(), "hello"sv.bytes());
    }

    Vector<u8> file_body;
    append_storage_string(file_body, "text/plain"sv);
    append_storage_bytes(file_body, "data"sv.bytes()); // ByteBuffer body
    append_storage_string(file_body, "f.txt"sv);
    append_storage_signed_leb128(file_body, 1234); // i64 last modified

    {
        auto& file = unwrap_wrappable<Web::FileAPI::File>(MUST(storage_deserialize(serializable_storage_record("File"sv, 1, file_body))));
        EXPECT_EQ(file.name(), "f.txt"_string);
        EXPECT_EQ(file.last_modified(), 1234);
        EXPECT_EQ(file.type(), "text/plain"_string);
        EXPECT_EQ(file.raw_bytes(), "data"sv.bytes());
    }

    {
        Vector<u8> body;
        append_storage_leb128(body, 1);
        frozen_serializable_value(body, "File"sv, 1, file_body);
        auto& list = unwrap_wrappable<Web::FileAPI::FileList>(MUST(storage_deserialize(serializable_storage_record("FileList"sv, 1, body))));
        EXPECT_EQ(list.length(), 1u);
        EXPECT_EQ(list.item(0)->name(), "f.txt"_string);
    }
}

TEST_CASE(webidl_serializables_round_trip)
{
    {
        Vector<u8> body;
        append_storage_string(body, "AbortError"sv);
        append_storage_ascii_utf16(body, "stop"sv);
        auto& exception = unwrap_wrappable<Web::WebIDL::DOMException>(MUST(storage_deserialize(serializable_storage_record("DOMException"sv, 1, body))));
        EXPECT(exception.name() == "AbortError"sv);
        EXPECT(exception.message() == "stop"sv);
    }

    {
        Vector<u8> body;
        append_storage_string(body, "QuotaExceededError"sv);
        append_storage_ascii_utf16(body, "over"sv);
        body.append(1); // quota present
        append_little_endian_double(body, 100.0);
        body.append(1); // requested present
        append_little_endian_double(body, 200.0);
        auto& error = unwrap_wrappable<Web::WebIDL::QuotaExceededError>(MUST(storage_deserialize(serializable_storage_record("QuotaExceededError"sv, 1, body))));
        EXPECT(error.name() == "QuotaExceededError"sv);
        EXPECT(error.message() == "over"sv);
        EXPECT(error.quota().has_value());
        EXPECT_EQ(error.quota().value(), 100.0);
        EXPECT(error.requested().has_value());
        EXPECT_EQ(error.requested().value(), 200.0);
    }
}

TEST_CASE(image_serializables_round_trip)
{
    {
        Array<u8, 4> pixels { 1, 2, 3, 4 };
        auto image = MUST(principal_storage_deserialize(frozen_image_data_record({ pixels.data(), pixels.size() }, 1, 1, "srgb"sv)));
        EXPECT(image.boolean("v => v instanceof ImageData && v.width === 1 && v.height === 1 && v.data.join() === '1,2,3,4'"sv));
    }

    {
        Array<u8, 16> pixels {};
        auto& bitmap = unwrap_wrappable<Web::HTML::ImageBitmap>(MUST(storage_deserialize(image_bitmap_record(2, 2, 8, "BGRA8888"sv, "premultiplied"sv, { pixels.data(), pixels.size() }))));
        EXPECT_EQ(bitmap.width(), 2u);
        EXPECT_EQ(bitmap.height(), 2u);
        EXPECT(bitmap.frame()->color_space().data().has<Empty>());
    }

    {
        Array<u8, 16> pixels {};
        Array<u8, 3> display_p3 { 1, 12, 13 }; // CICP, SMPTE432 primaries, sRGB transfer characteristics
        auto& bitmap = unwrap_wrappable<Web::HTML::ImageBitmap>(MUST(storage_deserialize(image_bitmap_record(2, 2, 8, "BGRA8888"sv, "premultiplied"sv, { pixels.data(), pixels.size() }, { display_p3.data(), display_p3.size() }))));
        EXPECT_EQ(bitmap.width(), 2u);
        EXPECT_EQ(bitmap.height(), 2u);
        auto const& color_space = bitmap.frame()->color_space().data();
        EXPECT(color_space.has<Gfx::ColorSpace::CICP>());
        EXPECT_EQ(color_space.get<Gfx::ColorSpace::CICP>().color_primaries, Media::ColorPrimaries::SMPTE432);
        EXPECT_EQ(color_space.get<Gfx::ColorSpace::CICP>().transfer_characteristics, Media::TransferCharacteristics::SRGB);
    }
}

TEST_CASE(image_data_over_a_shrunk_resizable_buffer_has_no_pixels)
{
    // An ImageData whose data views all of a resizable buffer, which script can shrink after it arrives.
    Array<u8, 8> pixels { 1, 2, 3, 4, 5, 6, 7, 8 };
    Vector<u8> body;
    append_array_buffer_view_value(body, "Uint8ClampedArray"sv, BackingBuffer::Resizable, { pixels.data(), pixels.size() }, static_cast<u32>(pixels.size()), 0, static_cast<u32>(pixels.size()));
    append_storage_signed_leb128(body, 2);
    append_storage_signed_leb128(body, 1);
    append_storage_string(body, "srgb"sv);
    auto value = MUST(principal_storage_deserialize(serializable_storage_record("ImageData"sv, 1, body)));
    // NB: putImageData() throws an "InvalidStateError" DOMException for an ImageData whose pixels it cannot read.
    constexpr auto pixels_cannot_be_read = "v => { try { new OffscreenCanvas(2, 1).getContext('2d').putImageData(v, 0, 0); return false; } catch (error) { return error.name === 'InvalidStateError'; } }"sv;
    EXPECT(!value.boolean(pixels_cannot_be_read));

    EXPECT(value.boolean("v => v.data.buffer.resizable"sv));
    (void)value.apply("v => v.data.buffer.resize(4)"sv);

    // The data no longer has room for the pixels, so they are not read: putImageData() and createImageBitmap() see
    // no pixels, and WebGL uploads none.
    EXPECT(!value.boolean("v => v.data.buffer.detached"sv));
    EXPECT(value.boolean(pixels_cannot_be_read));
}

TEST_CASE(crypto_key_algorithm_variants_decode_from_frozen_bytes)
{
    for (auto const& golden : crypto_algorithm_goldens()) {
        auto record = crypto_key_full_record(golden.type, golden.usage, golden.algorithm, golden.handle);
        auto value = MUST(principal_storage_deserialize(record));
        if (golden.tag == KeyAlgorithmTag::EcKeyAlgorithm) {
            auto algorithm = property_of(value, "algorithm"sv);
            expect_utf16_equals(string_property(algorithm, "name"sv), "ECDSA"_utf16);
            expect_utf16_equals(string_property(algorithm, "namedCurve"sv), "P-256"_utf16);
        }
    }
}

TEST_CASE(crypto_key_with_an_invalid_ec_point_is_a_data_clone_error)
{
    Array<u8, 32> zero {};
    auto record = crypto_key_full_record("public"sv, "verify"sv, alg_ec_key_algorithm("ECDSA"sv, "P-256"sv), handle_ec_public_key(zero, zero));
    auto result = principal_storage_deserialize(record);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

TEST_CASE(crypto_key_with_an_ml_dsa_seed_that_does_not_match_its_public_key_is_a_data_clone_error)
{
    auto key = mldsa_44_key();
    auto other_key = mldsa_44_key(0xff);
    auto record = crypto_key_full_record("private"sv, "sign"sv, alg_key_algorithm("ML-DSA-44"sv), handle_triple_buffer(6, key.seed, other_key.public_key, key.expanded_key));
    auto result = principal_storage_deserialize(record);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

TEST_CASE(crypto_key_with_a_hybrid_kem_seed_that_does_not_match_its_public_key_is_a_data_clone_error)
{
    auto key = mlkem768_x25519_key();
    key.seed[0] ^= 1;
    auto record = crypto_key_full_record("private"sv, "decapsulateKey"sv, alg_key_algorithm("MLKEM768-X25519"sv), handle_double_buffer(12, key.seed, key.public_key));
    auto result = principal_storage_deserialize(record);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

TEST_CASE(crypto_key_with_a_hybrid_kem_handle_of_another_algorithm_is_a_data_clone_error)
{
    auto key = mlkem768_x25519_key();
    auto record = crypto_key_full_record("public"sv, "encapsulateKey"sv, alg_key_algorithm("MLKEM768-P256"sv), handle_single_buffer(11, key.public_key));
    auto result = principal_storage_deserialize(record);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

TEST_CASE(crypto_key_with_a_hybrid_kem_public_handle_and_a_private_type_is_a_data_clone_error)
{
    auto key = mlkem768_x25519_key();
    auto record = crypto_key_full_record("private"sv, "decapsulateKey"sv, alg_key_algorithm("MLKEM768-X25519"sv), handle_single_buffer(11, key.public_key));
    auto result = principal_storage_deserialize(record);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

TEST_CASE(crypto_key_with_an_ml_kem_public_key_that_fails_the_encapsulation_key_check_decodes)
{
    Array<u8, 800> public_key;
    public_key.fill(0xff);
    auto record = crypto_key_full_record("public"sv, "encapsulateBits"sv, alg_key_algorithm("ML-KEM-512"sv), handle_single_buffer(7, public_key));
    auto value = MUST(principal_storage_deserialize(record));
    EXPECT_EQ(storage_serialize(value).data.span(), record.data.span());
}

TEST_CASE(crypto_key_handle_variants_decode_from_frozen_bytes)
{
    for (auto const& golden : crypto_handle_goldens()) {
        auto record = crypto_key_full_record(golden.type, golden.usage, golden.algorithm, golden.handle);
        auto value = MUST(principal_storage_deserialize(record));
        EXPECT_EQ(storage_serialize(value).data.span(), record.data.span());
    }
}

TEST_CASE(crypto_key_ec_private_key_stored_without_its_public_key_or_with_its_parameters_decodes)
{
    auto x = p256_base_point_x();
    auto y = p256_base_point_y();
    auto d = p256_private_value_one();
    Vector<int> p256 { 1, 2, 840, 10045, 3, 1, 7 };
    auto algorithm = alg_ec_key_algorithm("ECDSA"sv, "P-256"sv);
    auto expected = crypto_key_full_record("private"sv, "sign"sv, algorithm, handle_ec_private_key(d, {}, Array<ReadonlyBytes, 2> { x, y }));

    // A stored EC private key may have its curve's parameters and may not have its public key. It is stored again with
    // its public key and without parameters.
    for (auto const& handle : { handle_ec_private_key(d, {}, {}), handle_ec_private_key(d, p256, {}), handle_ec_private_key(d, p256, Array<ReadonlyBytes, 2> { x, y }) }) {
        auto record = crypto_key_full_record("private"sv, "sign"sv, algorithm, handle);
        auto value = MUST(principal_storage_deserialize(record));
        EXPECT_EQ(storage_serialize(value).data.span(), expected.data.span());
    }
}

TEST_CASE(crypto_key_handle_completeness)
{
    // Every HandleTag needs a decode golden.
    auto goldens = crypto_handle_goldens();
    auto has_golden = [&](HandleTag tag) {
        for (auto const& golden : goldens) {
            if (golden.tag == tag)
                return true;
        }
        return false;
    };

    for (auto const& entry : Web::Crypto::s_handle_tag_expectations) {
        EXPECT_EQ(entry.expectation, Web::HTML::Expectation::PositiveGolden);
        EXPECT(has_golden(entry.tag));
    }
}

TEST_CASE(crypto_key_payload_version_rejects)
{
    Array<u8, 8> handle_bytes {};
    ReadonlyBytes handle { handle_bytes.data(), handle_bytes.size() };
    EXPECT(principal_storage_deserialize(crypto_key_secret_record(handle, handle.size())).is_error() == false);

    EXPECT(principal_storage_deserialize(serializable_storage_record("CryptoKey"sv, 0)).is_error());
    EXPECT(principal_storage_deserialize(serializable_storage_record("CryptoKey"sv, 255)).is_error());
    EXPECT(principal_storage_deserialize(serializable_storage_record("CryptoKey"sv, 0x10000)).is_error());
}

TEST_CASE(every_typed_array_constructor_decodes_from_frozen_bytes)
{
    auto decode_view = [](StringView constructor, u32 element_size, u32 array_length) {
        auto buffer_size = element_size * array_length;
        Vector<u8> backing;
        backing.resize(buffer_size);
        Vector<u8> value;
        append_array_buffer_view_value(value, constructor, BackingBuffer::Fixed, backing, buffer_size, 0, array_length);
        return MUST(storage_deserialize(storage_record_with_value(value)));
    };

    // Enumerate the same typed-array list deserialization accepts.
#define __JS_ENUMERATE(ClassName, snake_name, PrototypeName, ConstructorName, Type)                                            \
    {                                                                                                                          \
        auto element_size = static_cast<u32>(evaluate_for_testing(test_settings(), #ClassName ".BYTES_PER_ELEMENT"sv).number); \
        auto decoded = decode_view(#ClassName##sv, element_size, 2);                                                           \
        EXPECT(decoded.boolean("v => v instanceof " #ClassName ""sv));                                                         \
        EXPECT_EQ(number_property(decoded, "byteOffset"sv), 0u);                                                               \
        EXPECT_EQ(number_property(decoded, "byteLength"sv), element_size * 2u);                                                \
        EXPECT_EQ(number_property(decoded, "length"sv), 2u);                                                                   \
        if (#ClassName##sv == "BigInt64Array"sv || #ClassName##sv == "BigUint64Array"sv)                                       \
            EXPECT(decoded.boolean("v => typeof v[0] === \"bigint\""sv));                                                      \
        else                                                                                                                   \
            EXPECT(decoded.boolean("v => typeof v[0] === \"number\""sv));                                                      \
    }
    JS_ENUMERATE_TYPED_ARRAYS
#undef __JS_ENUMERATE

    {
        Vector<u8> backing;
        backing.resize(8);
        Vector<u8> value;
        append_array_buffer_view_value(value, "DataView"sv, BackingBuffer::Fixed, backing, 8u, 0u);
        auto data_view = MUST(storage_deserialize(storage_record_with_value(value)));
        EXPECT(data_view.boolean("v => v instanceof DataView"sv));
        EXPECT_EQ(number_property(data_view, "byteOffset"sv), 0u);
        EXPECT_EQ(number_property(data_view, "byteLength"sv), 8u);
    }
}

TEST_CASE(every_native_error_name_decodes_from_frozen_bytes)
{
    auto decode_error = [](StringView type_name) {
        Vector<u8> value { to_underlying(ValueTag::ErrorObject) };
        append_storage_string(value, type_name);
        value.append(0); // Optional message: absent
        value.append(0); // Optional cause: absent
        return MUST(storage_deserialize(storage_record_with_value(value)));
    };

    EXPECT(decode_error("Error"sv).boolean("v => v instanceof Error"sv));
    // Enumerate the same native-error list error_type_to_name() accepts.
#define __JS_ENUMERATE(ClassName, snake_name, PrototypeName, ConstructorName, ArrayType) \
    EXPECT(decode_error(#ClassName##sv).boolean("v => v instanceof " #ClassName ""sv));
    JS_ENUMERATE_NATIVE_ERRORS
#undef __JS_ENUMERATE
}

TEST_CASE(file_name_non_ascii_text_field_round_trips)
{
    Vector<u8> body;
    append_storage_string(body, "text/plain"sv);  // type
    append_storage_bytes(body, "data"sv.bytes()); // ByteBuffer body
    append_storage_string(body, "café.txt"sv);    // non-ASCII name via the folded little-endian-UTF-16 path
    append_storage_signed_leb128(body, 0);        // last modified

    auto& file = unwrap_wrappable<Web::FileAPI::File>(MUST(storage_deserialize(serializable_storage_record("File"sv, 1, body))));
    EXPECT_EQ(file.name(), "café.txt"_utf16);
}

TEST_CASE(file_name_with_lone_surrogate_round_trips)
{
    Vector<u8> body;
    append_storage_string(body, "text/plain"sv);
    append_storage_bytes(body, "data"sv.bytes());
    // A lone high surrogate written as a raw little-endian code unit.
    Array<u16, 4> name_units { 'f', 'i', 'l', 0xD800 };
    append_storage_utf16(body, name_units);
    append_storage_signed_leb128(body, 0);

    auto& file = unwrap_wrappable<Web::FileAPI::File>(MUST(storage_deserialize(serializable_storage_record("File"sv, 1, body))));
    Array<char16_t, 4> expected_name_units { 'f', 'i', 'l', 0xD800 };
    EXPECT_EQ(file.name(), Utf16String::from_utf16({ expected_name_units.data(), expected_name_units.size() }));
}

TEST_CASE(file_system_handles_decode_from_frozen_bytes)
{
    for (auto const& golden : file_system_handle_goldens())
        EXPECT(MUST(principal_storage_deserialize(golden.record)).is_object());

    // A FileSystemFileHandle does not locate a directory entry.
    Array path { ""sv, "directory"sv };
    EXPECT(principal_storage_deserialize(file_system_handle_record("FileSystemFileHandle"sv, FileSystemHandleRecordKind::Directory, path)).is_error());
}

TEST_CASE(serializable_registry_completeness)
{
    // Every registry entry must have a decode golden.
    Array covered {
        "Blob"sv,
        "CryptoKey"sv,
        "DOMException"sv,
        "DOMMatrix"sv,
        "DOMMatrixReadOnly"sv,
        "DOMPoint"sv,
        "DOMPointReadOnly"sv,
        "DOMQuad"sv,
        "DOMRect"sv,
        "DOMRectReadOnly"sv,
        "File"sv,
        "FileList"sv,
        "FileSystemDirectoryHandle"sv,
        "FileSystemFileHandle"sv,
        "FileSystemHandle"sv,
        "ImageBitmap"sv,
        "ImageData"sv,
        "Module"sv,
        "QuotaExceededError"sv,
    };
    auto is_covered = [&](StringView identifier) {
        for (auto candidate : covered) {
            if (candidate == identifier)
                return true;
        }
        return false;
    };

    EXPECT_EQ(Web::HTML::serializable_storage_registry().size(), covered.size());
    for (auto const& entry : Web::HTML::serializable_storage_registry())
        EXPECT(is_covered(entry.identifier));
}
