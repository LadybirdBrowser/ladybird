/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/String.h>
#include <AK/Vector.h>
#include <LibTest/TestCase.h>
#include <LibTextCodec/Decoder.h>

static ReadonlyBytes bytes(Vector<u8> const& data)
{
    return data.span();
}

static TextCodec::Decoder decoder_for(StringView encoding)
{
    auto decoder = TextCodec::decoder_for(encoding);
    VERIFY(decoder.has_value());
    return decoder.value();
}

static Vector<u32> process_code_points(TextCodec::Decoder decoder, ReadonlyBytes input)
{
    auto utf16 = MUST(decoder.to_utf16(input));
    EXPECT_EQ(Utf16String::from_utf8(MUST(decoder.to_utf8(input))), utf16);

    Vector<u32> code_points;
    for (auto code_point : utf16)
        code_points.append(code_point);
    return code_points;
}

TEST_CASE(test_utf8_decode)
{
    auto decoder = decoder_for("UTF-8"sv);
    // Bytes for U+1F600 GRINNING FACE
    auto test_string = "\xf0\x9f\x98\x80"sv.bytes();

    EXPECT(!decoder.to_utf8(test_string, TextCodec::ErrorMode::Fatal).is_error());

    auto processed_code_points = process_code_points(decoder, test_string);
    EXPECT(processed_code_points.size() == 1);
    EXPECT(processed_code_points[0] == 0x1F600);

    EXPECT_EQ(MUST(decoder.to_utf8(test_string)), StringView { test_string });
}

TEST_CASE(test_utf8_process_code_points)
{
    auto decoder = decoder_for("UTF-8"sv);
    auto test_string = "A\xf0\x9f\x98\x80"sv.bytes();

    EXPECT_EQ(process_code_points(decoder, test_string), (Vector<u32> { 0x41, 0x1F600 }));
}

TEST_CASE(test_utf8_process_code_points_replaces_surrogates)
{
    auto decoder = decoder_for("UTF-8"sv);
    auto utf8_encoded_surrogate_bytes = Vector<u8> { 0xed, 0xa0, 0x80 };
    auto utf8_encoded_surrogate = bytes(utf8_encoded_surrogate_bytes);

    EXPECT(decoder.to_utf8(utf8_encoded_surrogate, TextCodec::ErrorMode::Fatal).is_error());
    EXPECT_EQ(MUST(decoder.to_utf8(utf8_encoded_surrogate)), "\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbd"sv);
    EXPECT_EQ(process_code_points(decoder, utf8_encoded_surrogate), (Vector<u32> { 0xfffd, 0xfffd, 0xfffd }));
}

TEST_CASE(test_utf8_process_code_points_replaces_truncated_tail_as_single_error)
{
    auto decoder = decoder_for("UTF-8"sv);
    auto truncated_tail_bytes = Vector<u8> { 0xf0, 0x9f, 0x98 };
    auto truncated_tail = bytes(truncated_tail_bytes);

    EXPECT(decoder.to_utf8(truncated_tail, TextCodec::ErrorMode::Fatal).is_error());
    EXPECT_EQ(MUST(decoder.to_utf8(truncated_tail)), "\xef\xbf\xbd"sv);
    EXPECT_EQ(process_code_points(decoder, truncated_tail), (Vector<u32> { 0xfffd }));
}

TEST_CASE(test_utf8_process_code_points_replaces_overlong_sequences)
{
    auto decoder = decoder_for("UTF-8"sv);
    auto overlong_null_bytes = Vector<u8> { 0xc0, 0x80 };
    auto overlong_null = bytes(overlong_null_bytes);

    EXPECT(decoder.to_utf8(overlong_null, TextCodec::ErrorMode::Fatal).is_error());
    EXPECT_EQ(MUST(decoder.to_utf8(overlong_null)), "\xef\xbf\xbd\xef\xbf\xbd"sv);
    EXPECT_EQ(process_code_points(decoder, overlong_null), (Vector<u32> { 0xfffd, 0xfffd }));
}

TEST_CASE(test_utf8_process_code_points_restores_invalid_second_byte)
{
    auto decoder = decoder_for("UTF-8"sv);
    auto overlong_three_byte_sequence_bytes = Vector<u8> { 0xe0, 0x80, 0x80 };
    auto overlong_three_byte_sequence = bytes(overlong_three_byte_sequence_bytes);
    auto out_of_range_four_byte_sequence_bytes = Vector<u8> { 0xf4, 0x90, 0x80, 0x80 };
    auto out_of_range_four_byte_sequence = bytes(out_of_range_four_byte_sequence_bytes);

    EXPECT(decoder.to_utf8(overlong_three_byte_sequence, TextCodec::ErrorMode::Fatal).is_error());
    EXPECT_EQ(MUST(decoder.to_utf8(overlong_three_byte_sequence)), "\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbd"sv);
    EXPECT_EQ(process_code_points(decoder, overlong_three_byte_sequence), (Vector<u32> { 0xfffd, 0xfffd, 0xfffd }));

    EXPECT(decoder.to_utf8(out_of_range_four_byte_sequence, TextCodec::ErrorMode::Fatal).is_error());
    EXPECT_EQ(MUST(decoder.to_utf8(out_of_range_four_byte_sequence)), "\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbd"sv);
    EXPECT_EQ(process_code_points(decoder, out_of_range_four_byte_sequence), (Vector<u32> { 0xfffd, 0xfffd, 0xfffd, 0xfffd }));
}

TEST_CASE(test_utf16be_decode)
{
    auto decoder = decoder_for("UTF-16BE"sv);
    // This is the output of `python3 -c "print('säk😀'.encode('utf-16be'))"`.
    auto test_string = "\x00s\x00\xe4\x00k\xd8=\xde\x00"sv.bytes();

    auto utf8 = MUST(decoder.to_utf8(test_string, TextCodec::ErrorMode::Fatal));
    EXPECT_EQ(utf8, "säk😀"sv);
}

TEST_CASE(test_utf16be_process_code_points)
{
    auto decoder = decoder_for("UTF-16BE"sv);

    EXPECT_EQ(process_code_points(decoder, bytes({ 0xfe, 0xff, 0x00, 'A', 0xd8, 0x3d, 0xde, 0x00 })), (Vector<u32> { 0xfeff, 0x41, 0x1F600 }));
    EXPECT_EQ(process_code_points(decoder, bytes({ 0xd8, 0x3d, 0x00, 'A', 0xde, 0x00 })), (Vector<u32> { 0xfffd, 0x41, 0xfffd }));
    EXPECT_EQ(process_code_points(decoder, bytes({ 0x00, 'A', 0xff })), (Vector<u32> { 0x41, 0xfffd }));
    EXPECT_EQ(MUST(decoder.to_utf8(bytes({ 0x00, 'A', 0xff }))), "A\xef\xbf\xbd"sv);
}

TEST_CASE(test_utf16le_decode)
{
    auto decoder = decoder_for("UTF-16LE"sv);
    // This is the output of `python3 -c "print('säk😀'.encode('utf-16le'))"`.
    auto test_string = "s\x00\xe4\x00k\x00=\xd8\x00\xde"sv.bytes();

    auto utf8 = MUST(decoder.to_utf8(test_string, TextCodec::ErrorMode::Fatal));
    EXPECT_EQ(utf8, "säk😀"sv);
}

TEST_CASE(test_utf16le_process_code_points)
{
    auto decoder = decoder_for("UTF-16LE"sv);

    EXPECT_EQ(process_code_points(decoder, bytes({ 0xff, 0xfe, 'A', 0x00, 0x3d, 0xd8, 0x00, 0xde })), (Vector<u32> { 0xfeff, 0x41, 0x1F600 }));
    EXPECT_EQ(process_code_points(decoder, bytes({ 0x3d, 0xd8, 'A', 0x00, 0x00, 0xde })), (Vector<u32> { 0xfffd, 0x41, 0xfffd }));
    EXPECT_EQ(process_code_points(decoder, bytes({ 'A', 0x00, 0xff })), (Vector<u32> { 0x41, 0xfffd }));
    EXPECT_EQ(MUST(decoder.to_utf8(bytes({ 'A', 0x00, 0xff }))), "A\xef\xbf\xbd"sv);
}

TEST_CASE(test_decode_removes_only_the_sniffed_byte_order_mark)
{
    auto fallback_decoder = decoder_for("windows-1252"sv);

    auto inputs = Array {
        Vector<u8> { 0xef, 0xbb, 0xbf, 0xef, 0xbb, 0xbf, 'A' },
        Vector<u8> { 0xfe, 0xff, 0xfe, 0xff, 0x00, 'A' },
        Vector<u8> { 0xff, 0xfe, 0xff, 0xfe, 'A', 0x00 },
    };

    for (auto const& input_bytes : inputs) {
        auto input = bytes(input_bytes);
        EXPECT_EQ(MUST(TextCodec::decode_to_utf16(input, fallback_decoder)), u"\uFEFFA"sv);
        EXPECT_EQ(MUST(TextCodec::decode_to_utf8(input, fallback_decoder)), "\uFEFFA"sv);
    }
}
