/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <AK/Utf16StringBuilder.h>
#include <LibURL/Parser.h>
#include <UI/Qt/StringUtils.h>

AK::ByteString ak_byte_string_from_qstring(QString const& qstring)
{
    auto utf8_data = qstring.toUtf8();
    return AK::ByteString(utf8_data.data(), utf8_data.size());
}

AK::ByteString ak_byte_string_from_qbytearray(QByteArray const& qbytearray)
{
    return AK::ByteString(qbytearray.data(), qbytearray.size());
}

String ak_string_from_qstring(QString const& qstring)
{
    auto utf8_data = qstring.toUtf8();
    return MUST(String::from_utf8(StringView(utf8_data.data(), utf8_data.size())));
}

QString qstring_from_ak_string(StringView ak_string)
{
    return QString::fromUtf8(ak_string.characters_without_null_termination(), static_cast<qsizetype>(ak_string.length()));
}

Utf16String utf16_string_from_qstring(QString const& string)
{
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(string.utf16()), static_cast<size_t>(string.size()) });
}

QString qstring_from_utf16_string(Utf16View const& string)
{
    if (string.has_ascii_storage())
        return qstring_from_ak_string(string.ascii_bytes());
    if (string.has_latin1_storage()) {
        auto latin1 = string.latin1_span();
        return QString::fromLatin1(reinterpret_cast<char const*>(latin1.data()), static_cast<qsizetype>(latin1.size()));
    }
    return QString::fromUtf16(string.utf16_span().data(), static_cast<qsizetype>(string.length_in_code_units()));
}

QString escape_ampersands(QString text)
{
    return text.replace(QLatin1Char('&'), QStringLiteral("&&"));
}

QString unescape_ampersands(QString text)
{
    return text.replace(QStringLiteral("&&"), QStringLiteral("&"));
}

QString vqformatted(StringView format, AK::TypeErasedFormatParams& parameters)
{
    Utf16StringBuilder builder;
    MUST(vformat(builder, format, parameters));
    return qstring_from_utf16_string(builder.view());
}

QByteArray qbytearray_from_ak_string(StringView ak_string)
{
    return { ak_string.characters_without_null_termination(), static_cast<qsizetype>(ak_string.length()) };
}

Optional<URL::URL> ak_url_from_qurl(QUrl const& qurl)
{
    auto encoded_url = qurl.toEncoded();
    return URL::Parser::basic_parse(StringView(encoded_url.constData(), encoded_url.size()));
}

u32 first_code_point_of_qstring(QString const& string)
{
    if (string.isEmpty())
        return 0;
    if (string.size() > 1 && string[0].isHighSurrogate() && string[1].isLowSurrogate())
        return QChar::surrogateToUcs4(string[0], string[1]);
    return string[0].unicode();
}
