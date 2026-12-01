/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefPtr.h>
#include <AK/Stream.h>
#include <AK/TypedTransfer.h>
#include <AK/Utf16StringBuilder.h>
#include <AK/Utf16StringData.h>
#include <AK/Utf8View.h>

#include <simdutf.h>

namespace AK::Detail {

// The shared C++/Rust representation uses fixed-width lengths.
#define VERIFY_UTF16_LENGTH(length) VERIFY(length <= MAX_LENGTH_IN_CODE_UNITS);

NonnullRefPtr<Utf16StringData> Utf16StringData::create_uninitialized(StorageType storage_type, size_t code_unit_length)
{
    auto allocation_size = allocation_size_for_string_data(storage_type == Utf16StringData::StorageType::Latin1, code_unit_length);

    void* slot = kmalloc(HeapPartition::String, allocation_size);
    VERIFY(slot);

    return adopt_ref(*new (slot) Utf16StringData(storage_type, code_unit_length));
}

template<typename ViewType>
NonnullRefPtr<Utf16StringData> Utf16StringData::create_from_code_point_iterable(ViewType const& view)
{
    size_t code_unit_length = 0;
    size_t code_point_length = 0;

    for (auto code_point : view) {
        code_unit_length += UnicodeUtils::code_unit_length_for_code_point(code_point);
        ++code_point_length;
    }

    VERIFY_UTF16_LENGTH(code_unit_length);

    auto string = create_uninitialized(StorageType::UTF16, code_unit_length);
    string->m_header.length_in_code_points = static_cast<u32>(code_point_length);

    size_t code_unit_index = 0;

    for (auto code_point : view) {
        (void)UnicodeUtils::code_point_to_utf16(code_point, [&](auto code_unit) {
            string->utf16_data()[code_unit_index++] = code_unit;
        });
    }

    return string;
}

// NB: Utf16String decodes WTF-8 with this too.
template NonnullRefPtr<Utf16StringData> Utf16StringData::create_from_code_point_iterable(Utf8View const&);

NonnullRefPtr<Utf16StringData> Utf16StringData::from_ascii(ReadonlyBytes ascii_string)
{
    VERIFY_UTF16_LENGTH(ascii_string.size());
    auto string = create_uninitialized(StorageType::Latin1, ascii_string.size());
    TypedTransfer<u8>::copy(string->latin1_data(), ascii_string.data(), ascii_string.size());
    return string;
}

NonnullRefPtr<Utf16StringData> Utf16StringData::create_uninitialized_ascii(size_t length_in_code_units, Bytes& buffer)
{
    VERIFY_UTF16_LENGTH(length_in_code_units);

    auto string = create_uninitialized(StorageType::Latin1, length_in_code_units);
    buffer = { string->latin1_data(), length_in_code_units };
    return string;
}

// Valid UTF-8 encodes nothing above U+00FF if no lead byte is above 0xC3.
static bool could_be_latin1(ReadonlyBytes utf8_string)
{
    // OPTIMIZATION: Scan fixed-size blocks without an early exit inside each one, so the compiler can vectorize it.
    static constexpr size_t BLOCK_SIZE = 64;
    static constexpr u8 MAX_LATIN1_LEAD_BYTE = 0xC3;

    auto const* bytes = utf8_string.data();
    auto size = utf8_string.size();
    size_t offset = 0;

    for (; offset + BLOCK_SIZE <= size; offset += BLOCK_SIZE) {
        u8 max_byte = 0;
        for (size_t i = 0; i < BLOCK_SIZE; ++i)
            max_byte = max(max_byte, bytes[offset + i]);
        if (max_byte > MAX_LATIN1_LEAD_BYTE)
            return false;
    }

    u8 max_byte = 0;
    for (; offset < size; ++offset)
        max_byte = max(max_byte, bytes[offset]);
    return max_byte <= MAX_LATIN1_LEAD_BYTE;
}

// The bitwise OR of all code units: it is at most 0xFF if they all fit in Latin-1, and at most 0x7F if they are ASCII.
static char16_t combined_code_units(ReadonlySpan<char16_t> utf16_string)
{
    char16_t combined = 0;
    for (auto code_unit : utf16_string)
        combined |= code_unit;
    return combined;
}

RefPtr<Utf16StringData> Utf16StringData::from_well_formed_utf8(StringView utf8_string)
{
    auto const* input = utf8_string.characters_without_null_termination();
    auto input_length = utf8_string.length();

    if (utf8_string.is_ascii()) {
        VERIFY_UTF16_LENGTH(input_length);

        auto string = create_uninitialized(StorageType::Latin1, input_length);
        TypedTransfer<u8>::copy(string->latin1_data(), utf8_string.bytes().data(), input_length);
        return string;
    }

    // NB: simdutf validates the input while converting it, and does not write past the length it computes even if the
    //     input turns out to be invalid. The conversions that report errors stop near the first one, so callers can
    //     fall back cheaply.
    if (could_be_latin1(utf8_string.bytes())) {
        auto latin1_length = simdutf::latin1_length_from_utf8(input, input_length);
        VERIFY_UTF16_LENGTH(latin1_length);

        auto string = create_uninitialized(StorageType::Latin1, latin1_length);

        auto result = simdutf::convert_utf8_to_latin1_with_errors(input, input_length, reinterpret_cast<char*>(string->latin1_data()));
        if (result.error != simdutf::SUCCESS)
            return nullptr;
        VERIFY(result.count == latin1_length);

        string->m_header.flags |= ContainsNonAscii;
        return string;
    }

    auto code_unit_length = simdutf::utf16_length_from_utf8(input, input_length);
    VERIFY_UTF16_LENGTH(code_unit_length);

    auto string = create_uninitialized(StorageType::UTF16, code_unit_length);

    auto result = simdutf::convert_utf8_to_utf16_with_errors(input, input_length, string->utf16_data());
    if (result.error != simdutf::SUCCESS)
        return nullptr;
    VERIFY(result.count == code_unit_length);

    return string;
}

NonnullRefPtr<Utf16StringData> Utf16StringData::from_utf8(StringView utf8_string)
{
    if (auto string = from_well_formed_utf8(utf8_string))
        return string.release_nonnull();
    return create_from_code_point_iterable(Utf8View { utf8_string });
}

NonnullRefPtr<Utf16StringData> Utf16StringData::from_utf8_with_replacement_character(StringView utf8_string)
{
    if (auto string = from_well_formed_utf8(utf8_string))
        return string.release_nonnull();

    auto const* input = utf8_string.characters_without_null_termination();
    auto input_length = utf8_string.length();

    // NB: simdutf replaces each maximal subpart of an ill-formed sequence with U+FFFD, which matches the UTF-8 decoder
    //     of the Encoding Standard.
    auto length_result = simdutf::utf16_length_from_utf8_with_replacement(input, input_length);
    VERIFY_UTF16_LENGTH(length_result.count);

    auto string = create_uninitialized(StorageType::UTF16, length_result.count);

    auto result = simdutf::convert_utf8_to_utf16_with_replacement(input, input_length, string->utf16_data(), length_result);
    VERIFY(result == length_result.count);

    return string;
}

NonnullRefPtr<Utf16StringData> Utf16StringData::from_utf16(Utf16View const& utf16_string)
{
    VERIFY_UTF16_LENGTH(utf16_string.length_in_code_units());
    RefPtr<Utf16StringData> string;

    if (utf16_string.has_latin1_storage()) {
        string = create_uninitialized(StorageType::Latin1, utf16_string.length_in_code_units());
        TypedTransfer<u8>::copy(string->latin1_data(), utf16_string.latin1_span().data(), utf16_string.length_in_code_units());
        if (!utf16_string.is_ascii())
            string->m_header.flags |= ContainsNonAscii;
    } else if (auto combined = combined_code_units(utf16_string.utf16_span()); combined <= 0xFF) {
        string = create_uninitialized(StorageType::Latin1, utf16_string.length_in_code_units());

        auto* latin1_data = reinterpret_cast<char*>(string->latin1_data());
        auto result = simdutf::convert_valid_utf16_to_latin1(utf16_string.utf16_span().data(), utf16_string.length_in_code_units(), latin1_data);
        VERIFY(result == utf16_string.length_in_code_units());
        if (combined > 0x7F)
            string->m_header.flags |= ContainsNonAscii;
    } else {
        string = create_uninitialized(StorageType::UTF16, utf16_string.length_in_code_units());
        TypedTransfer<char16_t>::copy(string->utf16_data(), utf16_string.utf16_span().data(), utf16_string.length_in_code_units());

        if (utf16_string.m_length_in_code_points != NumericLimits<size_t>::max())
            string->m_header.length_in_code_points = static_cast<u32>(utf16_string.m_length_in_code_points);
    }

    return string.release_nonnull();
}

NonnullRefPtr<Utf16StringData> Utf16StringData::from_string_builder(Utf16StringBuilder& builder)
{
    auto view = builder.view();

    auto code_unit_length = view.length_in_code_units();
    VERIFY_UTF16_LENGTH(code_unit_length);

    RefPtr<Utf16StringData> string;

    if (auto buffer = builder.leak_buffer_for_string_construction(Badge<Utf16StringData> {}); buffer.has_value()) {
        auto storage_type = view.has_latin1_storage() ? StorageType::Latin1 : StorageType::UTF16;
        string = adopt_ref(*new (buffer->buffer.data()) Utf16StringData { storage_type, code_unit_length });
        if (view.has_latin1_storage() && !view.is_ascii())
            string->m_header.flags |= ContainsNonAscii;
    } else {
        if (view.has_latin1_storage()) {
            string = create_uninitialized(StorageType::Latin1, code_unit_length);
            TypedTransfer<u8>::copy(string->latin1_data(), view.latin1_span().data(), code_unit_length);
            if (!view.is_ascii())
                string->m_header.flags |= ContainsNonAscii;
        } else {
            string = create_uninitialized(StorageType::UTF16, code_unit_length);
            TypedTransfer<char16_t>::copy(string->utf16_data(), view.utf16_span().data(), code_unit_length);

            if (view.m_length_in_code_points != NumericLimits<size_t>::max())
                string->m_header.length_in_code_points = static_cast<u32>(view.m_length_in_code_points);
        }
    }

    return string.release_nonnull();
}

ErrorOr<NonnullRefPtr<Utf16StringData>> Utf16StringData::from_ipc_stream(Stream& stream, size_t length_in_code_units, bool has_latin1_storage)
{
    if (length_in_code_units > MAX_LENGTH_IN_CODE_UNITS)
        return Error::from_string_literal("String is too long");

    RefPtr<Utf16StringData> string;

    if (has_latin1_storage) {
        string = create_uninitialized(StorageType::Latin1, length_in_code_units);

        Bytes bytes { string->latin1_data(), length_in_code_units };
        TRY(stream.read_until_filled(bytes));

        if (!simdutf::validate_ascii(reinterpret_cast<char const*>(bytes.data()), bytes.size()))
            string->m_header.flags |= ContainsNonAscii;
    } else {
        string = create_uninitialized(StorageType::UTF16, length_in_code_units);

        Bytes bytes { reinterpret_cast<u8*>(string->utf16_data()), length_in_code_units * sizeof(char16_t) };
        TRY(stream.read_until_filled(bytes));
    }

    return string.release_nonnull();
}

NonnullRefPtr<Utf16StringData> Utf16StringData::to_well_formed(Utf16View const& utf16_string)
{
    VERIFY(!utf16_string.has_latin1_storage());

    auto string = create_uninitialized(StorageType::UTF16, utf16_string.length_in_code_units());
    simdutf::to_well_formed_utf16(utf16_string.utf16_span().data(), utf16_string.length_in_code_units(), string->utf16_data());

    return string;
}

size_t Utf16StringData::calculate_code_point_length() const
{
    ASSERT(!has_latin1_storage());

    if (simdutf::validate_utf16(utf16_data(), length_in_code_units()))
        return simdutf::count_utf16(utf16_data(), length_in_code_units());

    size_t code_points = 0;
    for ([[maybe_unused]] auto code_point : utf16_view())
        ++code_points;
    return code_points;
}

}
