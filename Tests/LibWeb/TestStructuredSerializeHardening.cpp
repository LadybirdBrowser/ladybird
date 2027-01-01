/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StructuredSerializeTestHelpers.h"

TEST_CASE(storage_reader_rejects_unknown_enum_like_identifiers)
{
    auto crypto_key = [](StringView type, StringView usage) {
        return principal_storage_deserialize(crypto_key_full_record(type, usage, alg_key_algorithm("HKDF"sv), handle_byte_buffer("0123456789abcdef"sv.bytes())));
    };
    EXPECT(!crypto_key("secret"sv, "deriveKey"sv).is_error());
    EXPECT(crypto_key("future-key-type"sv, "deriveKey"sv).is_error());
    EXPECT(crypto_key("secret"sv, "future-key-usage"sv).is_error());

    Array<u8, 4> pixels { 1, 2, 3, 255 };
    EXPECT(!storage_deserialize(frozen_image_data_record(pixels.span(), 1, 1, "srgb"sv)).is_error());
    EXPECT(storage_deserialize(frozen_image_data_record(pixels.span(), 1, 1, "future-color-space"sv)).is_error());

    EXPECT(!storage_deserialize(image_bitmap_record(1, 1, 4, "BGRA8888"sv, "premultiplied"sv, pixels.span())).is_error());
    EXPECT(storage_deserialize(image_bitmap_record(1, 1, 4, "FutureBitmapFormat"sv, "premultiplied"sv, pixels.span())).is_error());
    EXPECT(storage_deserialize(image_bitmap_record(1, 1, 4, "BGRA8888"sv, "future-alpha-type"sv, pixels.span())).is_error());

    EXPECT(storage_deserialize(serializable_storage_record("FutureSerializableInterface"sv, 1)).is_error());
}

TEST_CASE(storage_reader_rejects_unknown_and_reserved_serializable_versions)
{
    // CryptoKey is covered separately because it is [SecureContext].
    Array identifiers {
        "Blob"sv,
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

    for (auto identifier : identifiers) {
        EXPECT(storage_deserialize(serializable_storage_record(identifier, 255)).is_error());
        EXPECT(storage_deserialize(serializable_storage_record(identifier, 0)).is_error());
        EXPECT(storage_deserialize(serializable_storage_record(identifier, 0x10000)).is_error());
    }
}

TEST_CASE(storage_reader_rejects_valid_payload_with_wrong_version)
{
    (void)test_settings();

    // A well-formed DOMPoint payload decodes under the supported version...
    Vector<u8> point_body;
    append_little_endian_double(point_body, 1.0);
    append_little_endian_double(point_body, 2.0);
    append_little_endian_double(point_body, 3.0);
    append_little_endian_double(point_body, 4.0);
    EXPECT(!storage_deserialize(serializable_storage_record("DOMPoint"sv, 1, point_body)).is_error());

    // ...but the same payload under any other version must be a clean version error, not a
    // misparse of the body under the wrong shape.
    EXPECT(storage_deserialize(serializable_storage_record("DOMPoint"sv, 0, point_body)).is_error());
    EXPECT(storage_deserialize(serializable_storage_record("DOMPoint"sv, 2, point_body)).is_error());
}

TEST_CASE(storage_reader_rejects_wrong_nested_serializable_type)
{
    (void)test_settings();
    auto point = Web::Geometry::DOMPoint::create();
    auto point_body = serialized_object_body(point);

    auto blob = Web::FileAPI::Blob::create(MUST(ByteBuffer::copy("x"sv.bytes())), "text/plain"_utf16);
    auto blob_body = serialized_object_body(blob);

    // FileList v1 whose one entry is a DOMPoint, not a File.
    Vector<u8> file_list_body;
    append_storage_leb128(file_list_body, 1); // file count
    file_list_body.append(point_body.data(), point_body.size());
    EXPECT(storage_deserialize(serializable_storage_record("FileList"sv, 1, file_list_body)).is_error());

    // DOMQuad v1 whose first point is a Blob, not a DOMPoint.
    EXPECT(storage_deserialize(serializable_storage_record("DOMQuad"sv, 1, blob_body)).is_error());

    // ImageData v1 whose data sub-value is a DOMPoint, not a Uint8ClampedArray.
    EXPECT(storage_deserialize(serializable_storage_record("ImageData"sv, 1, point_body)).is_error());
}

TEST_CASE(storage_reader_rejects_unknown_version_in_nested_serializable)
{
    // Version rejection must recurse into payload bodies.
    Vector<u8> nested_file;
    nested_file.append(to_underlying(ValueTag::SerializableObject));
    append_storage_ascii_utf16(nested_file, "File"sv);
    append_storage_leb128(nested_file, 255); // unknown File payload version

    Vector<u8> file_list_body;
    append_storage_leb128(file_list_body, 1); // file count
    file_list_body.append(nested_file.data(), nested_file.size());

    EXPECT(storage_deserialize(serializable_storage_record("FileList"sv, 1, file_list_body)).is_error());
}

TEST_CASE(storage_reader_rejects_malformed_container_and_truncation)
{
    auto deserialize_bytes = [](Vector<u8> const& bytes) {
        Web::HTML::StorageSerializationRecord record { MUST(ByteBuffer::copy(bytes.span())) };
        return storage_deserialize(record).is_error();
    };

    // Invalid magic.
    {
        Vector<u8> bytes { 'N', 'O', 'P', 'E' };
        append_storage_leb128(bytes, 1);
        append_storage_leb128(bytes, 0);
        bytes.append(to_underlying(ValueTag::SerializableObject));
        EXPECT(deserialize_bytes(bytes));
    }

    // Unsupported storage format version.
    {
        Vector<u8> bytes { 'L', 'B', 'S', 'C' };
        append_storage_leb128(bytes, 2);
        append_storage_leb128(bytes, 0);
        EXPECT(deserialize_bytes(bytes));
    }

    // Unsupported storage format version in a multi-byte varint.
    {
        Vector<u8> bytes { 'L', 'B', 'S', 'C' };
        append_storage_leb128(bytes, 0x10000);
        append_storage_leb128(bytes, 0);
        EXPECT(deserialize_bytes(bytes));
    }

    // Unknown header flags.
    {
        Vector<u8> bytes { 'L', 'B', 'S', 'C' };
        append_storage_leb128(bytes, 1);
        append_storage_leb128(bytes, 1);
        bytes.append(to_underlying(ValueTag::NullPrimitive));
        EXPECT(deserialize_bytes(bytes));
    }

    // Unknown header flags in a multi-byte varint.
    {
        Vector<u8> bytes { 'L', 'B', 'S', 'C' };
        append_storage_leb128(bytes, 1);
        append_storage_leb128(bytes, 0x10000);
        bytes.append(to_underlying(ValueTag::NullPrimitive));
        EXPECT(deserialize_bytes(bytes));
    }

    // Truncated right after the interface identifier — the payload-version varint is missing.
    {
        Vector<u8> bytes { 'L', 'B', 'S', 'C' };
        append_storage_leb128(bytes, 1);
        append_storage_leb128(bytes, 0);
        bytes.append(to_underlying(ValueTag::SerializableObject));
        append_storage_ascii_utf16(bytes, "DOMPoint"sv);
        EXPECT(deserialize_bytes(bytes));
    }
}

TEST_CASE(storage_reader_rejects_invalid_value_tags)
{
    auto with_tag = [](u8 tag) {
        Vector<u8> value;
        value.append(tag);
        return storage_record_with_value(value);
    };

    EXPECT(storage_deserialize(with_tag(to_underlying(ValueTag::Empty))).is_error()); // Reserved value.
    EXPECT(storage_deserialize(with_tag(99)).is_error());                             // Beyond the last defined tag.
}

TEST_CASE(storage_reader_rejects_an_object_reference_past_the_memory)
{
    // Nothing has been deserialized yet, so there is no object for any index to name.
    for (u32 index : { 0u, NumericLimits<u32>::max() }) {
        Vector<u8> value { to_underlying(ValueTag::ObjectReference) };
        append_storage_leb128(value, index);
        EXPECT(storage_deserialize(storage_record_with_value(value)).is_error());
    }
}

TEST_CASE(storage_reader_rejects_a_resizable_array_buffer_longer_than_its_max_byte_length)
{
    auto resizable_array_buffer_record = [](u32 byte_length, u32 max_byte_length) {
        Vector<u8> value { to_underlying(ValueTag::ResizeableArrayBuffer) };
        append_storage_leb128(value, byte_length);
        value.resize(value.size() + byte_length);
        append_storage_leb128(value, max_byte_length);
        return storage_record_with_value(value);
    };

    EXPECT(storage_deserialize(resizable_array_buffer_record(8, 4)).is_error());
    EXPECT(!storage_deserialize(resizable_array_buffer_record(8, 8)).is_error());
}

TEST_CASE(transfer_receiver_rejects_a_resizable_array_buffer_longer_than_its_max_byte_length)
{
    static constexpr u8 resizable_array_buffer_transfer_type = 3;
    auto receive = [](size_t byte_length, size_t max_byte_length) {
        IPC::MessageBuffer holder;
        IPC::Encoder encoder { holder };
        MUST(encoder.encode(resizable_array_buffer_transfer_type));
        MUST(encoder.encode(MUST(ByteBuffer::create_zeroed(byte_length))));
        MUST(encoder.encode(max_byte_length));
        return receive_transfer_data_holder(move(holder));
    };

    EXPECT(receive(8, 4).is_error());
    EXPECT(!receive(8, 8).is_error());
}

TEST_CASE(transfer_receiver_rejects_an_unknown_transfer_type)
{
    IPC::MessageBuffer holder;
    IPC::Encoder encoder { holder };
    MUST(encoder.encode(static_cast<u8>(0xEE)));
    EXPECT(receive_transfer_data_holder(move(holder)).is_error());
}

TEST_CASE(storage_reader_rejects_a_truncated_or_overlong_int32)
{
    auto int32_record = [](Vector<u8> const& body) {
        Vector<u8> value { to_underlying(ValueTag::Int32Primitive) };
        value.append(body.data(), body.size());
        return storage_record_with_value(value);
    };

    // No varint at all after the tag.
    EXPECT(storage_deserialize(int32_record({})).is_error());

    // A varint whose continuation bit is set but whose remaining bytes never arrive.
    EXPECT(storage_deserialize(int32_record({ 0x80 })).is_error());

    // More continuation bytes than an i32 can hold.
    EXPECT(storage_deserialize(int32_record({ 0x80, 0x80, 0x80, 0x80, 0x80, 0x01 })).is_error());

    // A well-formed signed LEB128 still decodes.
    Vector<u8> body;
    append_storage_signed_leb128(body, -2);
    auto decoded = MUST(storage_deserialize(int32_record(body)));
    EXPECT(decoded.boolean("v => typeof v === \"number\" && Object.is(v | 0, v)"sv));
    EXPECT_EQ(decoded.as_double(), -2);
}

TEST_CASE(storage_reader_rejects_trailing_bytes)
{
    Vector<u8> with_trailing;
    with_trailing.append(to_underlying(ValueTag::NullPrimitive));
    with_trailing.append(0xff); // junk after the value
    EXPECT(storage_deserialize(storage_record_with_value(with_trailing)).is_error());

    Vector<u8> clean;
    clean.append(to_underlying(ValueTag::NullPrimitive));
    EXPECT(!storage_deserialize(storage_record_with_value(clean)).is_error());
}

TEST_CASE(storage_reader_decodes_latin1_flagged_string_with_non_ascii_bytes)
{
    Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
    append_storage_string_header(value, /*is_latin1=*/true, 1);
    value.append(0xE9); // U+00E9
    auto decoded = MUST(storage_deserialize(storage_record_with_value(value)));
    EXPECT(decoded.is_string());
    expect_utf16_equals(decoded.as_string(), Utf16String::from_utf8("é"sv));
}

TEST_CASE(storage_reader_decodes_ascii_content_flagged_as_utf16)
{
    // Compact string storage is not enforced on read.
    Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
    Array<u16, 2> code_units { 'h', 'i' };
    append_storage_utf16(value, code_units);
    auto decoded = MUST(storage_deserialize(storage_record_with_value(value)));
    EXPECT(decoded.is_string());
    expect_utf16_equals(decoded.as_string(), Utf16String::from_utf8("hi"sv));
}

TEST_CASE(storage_reader_decodes_a_mixed_ascii_and_non_ascii_string)
{
    Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
    Array<u16, 4> code_units { 'c', 'a', 'f', 0x00E9 }; // "café"
    append_storage_utf16(value, code_units);
    auto decoded = MUST(storage_deserialize(storage_record_with_value(value)));
    EXPECT(decoded.is_string());
    expect_utf16_equals(decoded.as_string(), Utf16String::from_utf8("café"sv));
}

TEST_CASE(storage_reader_rejects_a_string_with_fewer_bytes_than_its_length_claim)
{
    auto string_record = [](Vector<u8> const& body) {
        Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
        value.append(body.data(), body.size());
        return storage_record_with_value(value);
    };

    // Latin-1: one byte per code unit, so two code units need two bytes — only one is present.
    {
        Vector<u8> body;
        append_storage_string_header(body, /*is_latin1=*/true, 2);
        body.append('h'); // one byte, not two
        EXPECT(storage_deserialize(string_record(body)).is_error());
    }

    // UTF-16: two bytes per code unit, so two code units need four bytes — only two are present.
    {
        Vector<u8> body;
        append_storage_string_header(body, /*is_latin1=*/false, 2);
        append_little_endian_u16(body, u'h'); // one code unit (two bytes), not two
        EXPECT(storage_deserialize(string_record(body)).is_error());
    }
}

TEST_CASE(storage_reader_rejects_a_string_with_a_missing_or_truncated_length)
{
    auto string_record = [](Vector<u8> const& body) {
        Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
        value.append(body.data(), body.size());
        return storage_record_with_value(value);
    };

    // No length varint at all.
    EXPECT(storage_deserialize(string_record({})).is_error());

    // A length varint whose continuation bit is set but whose remaining bytes never arrive.
    {
        Vector<u8> body;
        body.append(0x80); // continues, then EOF
        EXPECT(storage_deserialize(string_record(body)).is_error());
    }
}

TEST_CASE(storage_reader_decodes_a_string_with_a_non_canonical_length)
{
    // LEB128 canonical form is not enforced on read.
    Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
    value.append(0x85); // (2 << 1) | ascii == 5, written overlong as two bytes
    value.append(0x00);
    value.append('h');
    value.append('i');
    auto decoded = MUST(storage_deserialize(storage_record_with_value(value)));
    EXPECT(decoded.is_string());
    expect_utf16_equals(decoded.as_string(), Utf16String::from_utf8("hi"sv));
}

TEST_CASE(storage_reader_reads_a_string_to_its_length_not_the_end_of_the_record)
{
    // A surplus byte after the declared string length is trailing data.
    Vector<u8> value { to_underlying(ValueTag::StringPrimitive) };
    append_storage_ascii_utf16(value, "hi"sv);
    value.append(0xFF); // one byte past the string
    EXPECT(storage_deserialize(storage_record_with_value(value)).is_error());
}

TEST_CASE(storage_reader_rejects_invalid_bigint)
{
    auto with_bytes = [](ReadonlyBytes signed_binary) {
        Vector<u8> value;
        value.append(to_underlying(ValueTag::BigIntPrimitive));
        append_storage_leb128(value, signed_binary.size());
        value.append(signed_binary.data(), signed_binary.size());
        return storage_record_with_value(value);
    };

    // A signed-binary BigInt needs at least the sign byte.
    EXPECT(storage_deserialize(with_bytes({})).is_error());

    Array<u8, 3> valid { 0x00, 0x03, 0xE7 }; // +999
    EXPECT(!storage_deserialize(with_bytes({ valid.data(), valid.size() })).is_error());
}

TEST_CASE(storage_reader_rejects_non_array_buffer_backed_view)
{
    Vector<u8> value;
    value.append(to_underlying(ValueTag::ArrayBufferView));
    value.append(to_underlying(ValueTag::NullPrimitive)); // the backing sub-value
    EXPECT(storage_deserialize(storage_record_with_value(value)).is_error());
}
TEST_CASE(storage_reader_rejects_out_of_bounds_array_buffer_view)
{
    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 8, 16, 0, 2)).is_error());

    // Caught in 64 bits before the engine's u32 element-access check can wrap.
    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 8, 0, 0, 0x20000000)).is_error());

    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 16, 1000, 0, 2)).is_error());

    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 16, 8, 1, 1)).is_error());

    EXPECT(!storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 16, 16, 0, 2)).is_error());
}

TEST_CASE(storage_reader_validates_length_tracking_array_buffer_views)
{
    // Length-tracking views are only valid over resizable buffers.
    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Fixed, 16, {}, 0, {})).is_error());
    EXPECT(storage_deserialize(array_buffer_view_record("DataView"sv, BackingBuffer::Fixed, 16, {}, 0)).is_error());

    EXPECT(storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Resizable, 16, {}, 0, 2)).is_error());

    EXPECT(!storage_deserialize(array_buffer_view_record("Float64Array"sv, BackingBuffer::Resizable, 16, {}, 0, {})).is_error());
    EXPECT(!storage_deserialize(array_buffer_view_record("DataView"sv, BackingBuffer::Resizable, 16, {}, 0)).is_error());
}

TEST_CASE(storage_reader_rejects_array_with_invalid_length_property)
{
    // A corrupt record can try to redefine Array's non-configurable length property.
    auto array_with_length_value = [](Vector<u8> const& length_value) {
        Vector<u8> value;
        value.append(to_underlying(ValueTag::ArrayObject));
        append_storage_leb128(value, 0);                        // ArrayCreate length
        value.append(length_value.data(), length_value.size()); // property value, then its key
        append_storage_ascii_utf16(value, "length"sv);
        value.append(to_underlying(ValueTag::EndObject));
        return storage_record_with_value(value);
    };

    Vector<u8> non_integer_length;
    non_integer_length.append(to_underlying(ValueTag::NumberPrimitive));
    append_little_endian_double(non_integer_length, 3.5);
    EXPECT(storage_deserialize(array_with_length_value(non_integer_length)).is_error());

    Vector<u8> integer_length;
    integer_length.append(to_underlying(ValueTag::NumberPrimitive));
    append_little_endian_double(integer_length, 5.0);
    EXPECT(storage_deserialize(array_with_length_value(integer_length)).is_error());
}

TEST_CASE(storage_reader_rejects_an_object_without_a_terminator)
{
    Vector<u8> value;
    value.append(to_underlying(ValueTag::Object));
    value.append(to_underlying(ValueTag::NumberPrimitive)); // one complete property...
    append_little_endian_double(value, 1.0);
    append_storage_ascii_utf16(value, "a"sv);
    // ...then EOF instead of EndObject.
    EXPECT(storage_deserialize(storage_record_with_value(value)).is_error());
}

TEST_CASE(storage_reader_rejects_end_object_tag_where_a_value_is_expected)
{
    auto rejects = [](Vector<u8> const& value) {
        EXPECT(storage_deserialize(storage_record_with_value(value)).is_error());
    };

    // At the top level.
    rejects({ to_underlying(ValueTag::EndObject) });

    // As a Map key.
    {
        Vector<u8> value { to_underlying(ValueTag::MapObject) };
        append_storage_leb128(value, 1);                  // entry count
        value.append(to_underlying(ValueTag::EndObject)); // key
        rejects(value);
    }

    // As a Map value (after a valid key).
    {
        Vector<u8> value { to_underlying(ValueTag::MapObject) };
        append_storage_leb128(value, 1);                        // entry count
        value.append(to_underlying(ValueTag::NumberPrimitive)); // key
        append_little_endian_double(value, 1.0);
        value.append(to_underlying(ValueTag::EndObject)); // value
        rejects(value);
    }

    // As a Set entry.
    {
        Vector<u8> value { to_underlying(ValueTag::SetObject) };
        append_storage_leb128(value, 1);                  // entry count
        value.append(to_underlying(ValueTag::EndObject)); // entry
        rejects(value);
    }
}

TEST_CASE(storage_reader_does_not_overallocate_on_huge_vector_count)
{
    Vector<u8> body;
    append_storage_string(body, "secret"sv);
    body.append(0); // [[extractable]] = false
    auto algorithm = alg_key_algorithm("HKDF"sv);
    body.append(algorithm.data(), algorithm.size());
    append_storage_leb128(body, NumericLimits<u64>::max()); // [[usages]] count
    EXPECT(principal_storage_deserialize(serializable_storage_record("CryptoKey"sv, 1, body)).is_error());
}

TEST_CASE(crypto_key_with_truncated_handle_is_rejected)
{
    Array<u8, 8> handle_bytes {};
    ReadonlyBytes handle { handle_bytes.data(), handle_bytes.size() };

    EXPECT(principal_storage_deserialize(crypto_key_secret_record(handle, 128)).is_error());

    EXPECT(!principal_storage_deserialize(crypto_key_secret_record(handle, handle.size())).is_error());
}
