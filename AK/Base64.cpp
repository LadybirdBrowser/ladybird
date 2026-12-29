/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <simdutf.h>

namespace AK {

static ErrorOr<ByteBuffer> decode_base64_impl(StringView input, simdutf::base64_options options)
{
    auto* data = input.characters_without_null_termination();
    auto output = TRY(ByteBuffer::create_uninitialized(simdutf::maximal_binary_length_from_base64(data, input.length())));
    auto result = simdutf::base64_to_binary(data, input.length(), reinterpret_cast<char*>(output.data()), options);
    if (result.error == simdutf::BASE64_INPUT_REMAINDER)
        return Error::from_string_literal("Invalid trailing data");
    if (result.error != simdutf::SUCCESS)
        return Error::from_string_literal("Invalid base64 character");
    output.resize(result.count);
    return output;
}

ErrorOr<ByteBuffer> decode_base64(StringView input)
{
    return decode_base64_impl(input, simdutf::base64_default);
}

ErrorOr<ByteBuffer> decode_base64url(StringView input)
{
    return decode_base64_impl(input, simdutf::base64_url);
}

static ErrorOr<String> encode_base64_impl(ReadonlyBytes input, simdutf::base64_options options)
{
    auto length = simdutf::base64_length_from_binary(input.size(), options);
    if (length < input.size() || length > NumericLimits<u32>::max())
        return Error::from_string_literal("Base64 output is too long");

    auto encode = [&](char* output) {
        simdutf::binary_to_base64(reinterpret_cast<char const*>(input.data()), input.size(), output, options);
    };
    if (length <= String::MAX_SHORT_STRING_BYTE_COUNT) {
        char buffer[String::MAX_SHORT_STRING_BYTE_COUNT];
        encode(buffer);
        return String::from_ascii_short_string_without_validation(buffer, length);
    }

    u8* buffer = nullptr;
    auto output = TRY(Detail::StringData::create_uninitialized(length, buffer));
    encode(reinterpret_cast<char*>(buffer));
    return String { move(output) };
}

ErrorOr<String> encode_base64(ReadonlyBytes input, OmitPadding omit_padding)
{
    return encode_base64_impl(input, omit_padding == OmitPadding::Yes ? simdutf::base64_default_no_padding : simdutf::base64_default);
}

ErrorOr<String> encode_base64url(ReadonlyBytes input, OmitPadding omit_padding)
{
    return encode_base64_impl(input, omit_padding == OmitPadding::Yes ? simdutf::base64_url : simdutf::base64_url_with_padding);
}

}
