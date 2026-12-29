/*
 * Copyright (c) 2020, Tom Lebreux <tomlebreux@hotmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <AK/Base64.h>

TEST_CASE(round_trip)
{
    auto check = [](StringView input, StringView expected) {
        for (auto padding : { AK::OmitPadding::No, AK::OmitPadding::Yes }) {
            auto encoded = padding == AK::OmitPadding::Yes ? expected.trim("="sv, TrimMode::Right) : expected;
            EXPECT_EQ(TRY_OR_FAIL(encode_base64(input.bytes(), padding)), encoded);
            EXPECT_EQ(TRY_OR_FAIL(encode_base64url(input.bytes(), padding)), encoded);
            auto standard = TRY_OR_FAIL(decode_base64(encoded));
            auto url = TRY_OR_FAIL(decode_base64url(encoded));
            EXPECT_EQ(StringView { standard }, input);
            EXPECT_EQ(StringView { url }, input);
        }
    };
    check(""sv, ""sv);
    check("f"sv, "Zg=="sv);
    check("fo"sv, "Zm8="sv);
    check("foo"sv, "Zm9v"sv);
    check("foob"sv, "Zm9vYg=="sv);
    check("fooba"sv, "Zm9vYmE="sv);
    check("foobar"sv, "Zm9vYmFy"sv);
    check("hello!!world"sv, "aGVsbG8hIXdvcmxk"sv);
    check("Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua."sv, "TG9yZW0gaXBzdW0gZG9sb3Igc2l0IGFtZXQsIGNvbnNlY3RldHVyIGFkaXBpc2NpbmcgZWxpdCwgc2VkIGRvIGVpdXNtb2QgdGVtcG9yIGluY2lkaWR1bnQgdXQgbGFib3JlIGV0IGRvbG9yZSBtYWduYSBhbGlxdWEu"sv);
}

TEST_CASE(alphabets)
{
    auto input = "hello?world"sv;
    EXPECT_EQ(TRY_OR_FAIL(encode_base64(input.bytes())), "aGVsbG8/d29ybGQ="sv);
    EXPECT_EQ(TRY_OR_FAIL(encode_base64url(input.bytes())), "aGVsbG8_d29ybGQ="sv);
    EXPECT_EQ(TRY_OR_FAIL(encode_base64url(input.bytes(), AK::OmitPadding::Yes)), "aGVsbG8_d29ybGQ"sv);
    auto standard = TRY_OR_FAIL(decode_base64("aGVsbG8/d29ybGQ="sv));
    auto url = TRY_OR_FAIL(decode_base64url("aGVsbG8_d29ybGQ="sv));
    EXPECT_EQ(StringView { standard }, input);
    EXPECT_EQ(StringView { url }, input);
    EXPECT(decode_base64("aGVsbG8_d29ybGQ="sv).is_error());
    EXPECT(decode_base64url("aGVsbG8/d29ybGQ="sv).is_error());
}

TEST_CASE(whitespace)
{
    for (auto input : { " Zm9vYmFy "sv, "  \n\r \t Zm   9v   \t YmFy \n"sv, "  \n\r \t Zm9vYmFy \n"sv }) {
        auto standard = TRY_OR_FAIL(decode_base64(input));
        auto url = TRY_OR_FAIL(decode_base64url(input));
        EXPECT_EQ(StringView { standard }, "foobar"sv);
        EXPECT_EQ(StringView { url }, "foobar"sv);
    }
}

TEST_CASE(invalid)
{
    for (auto input : { "asdf\xffqwe"sv, "asdf\x80qwe"sv, "asdf:qwe"sv, "asdf=qwe"sv, "Y"sv, "YQ="sv, "="sv, "=="sv, "==="sv, "===="sv }) {
        EXPECT(decode_base64(input).is_error());
        EXPECT(decode_base64url(input).is_error());
    }
}
