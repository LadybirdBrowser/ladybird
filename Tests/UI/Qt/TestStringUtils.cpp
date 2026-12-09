/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/StringUtils.h>

#include <QUrl>

TEST_CASE(qurl_conversion_preserves_percent_encoding)
{
    constexpr Array encoded_urls {
        "web+test:path%20with%20spaces"sv,
        "web+test:%E2%98%83"sv,
        "web+test:path?value=a%26b%3Dc"sv,
    };

    for (auto encoded_url : encoded_urls) {
        auto qurl = QUrl::fromEncoded(QByteArray { encoded_url.characters_without_null_termination(), static_cast<qsizetype>(encoded_url.length()) });
        auto url = ak_url_from_qurl(qurl);
        VERIFY(url.has_value());
        EXPECT_EQ(url->to_string(), encoded_url);
    }
}

TEST_CASE(qurl_conversion_has_no_url_when_the_url_parser_rejects_it)
{
    constexpr Array encoded_urls {
        "http://1.2.3.4.5/"sv,
        "http://0x100000000/"sv,
    };

    for (auto encoded_url : encoded_urls) {
        auto qurl = QUrl::fromEncoded(QByteArray { encoded_url.characters_without_null_termination(), static_cast<qsizetype>(encoded_url.length()) });
        EXPECT(qurl.isValid());
        EXPECT(!ak_url_from_qurl(qurl).has_value());
    }
}

TEST_CASE(first_code_point_of_qstring_decodes_a_surrogate_pair)
{
    EXPECT_EQ(first_code_point_of_qstring(QString {}), 0u);
    EXPECT_EQ(first_code_point_of_qstring(QStringLiteral("a")), static_cast<u32>('a'));
    EXPECT_EQ(first_code_point_of_qstring(QString::fromUtf8("\xc3\xa9")), 0xE9u);
    EXPECT_EQ(first_code_point_of_qstring(QString::fromUtf8("\xf0\x9f\x98\x80")), 0x1F600u);
    EXPECT_EQ(first_code_point_of_qstring(QString::fromUtf8("\xf0\x9f\x98\x80x")), 0x1F600u);

    // A lone surrogate stays as it is, for the receiver to reject.
    QString lone_high_surrogate { QChar { static_cast<char16_t>(0xD83D) } };
    EXPECT_EQ(first_code_point_of_qstring(lone_high_surrogate), 0xD83Du);
}
