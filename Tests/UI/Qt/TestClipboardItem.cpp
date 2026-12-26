/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/Application.h>

#include <QMimeData>
#include <QStringList>
#include <QTemporaryFile>
#include <QUrl>
#include <QVariant>

namespace {

class CountingMimeData final : public QMimeData {
public:
    mutable QStringList reads;

protected:
    QVariant retrieveData(QString const& format, QMetaType type) const override
    {
        reads.append(format);
        return QMimeData::retrieveData(format, type);
    }
};

class WaylandMimeData final : public QMimeData {
public:
    QStringList formats() const override
    {
        auto formats = QMimeData::formats();
        formats.removeAll("text/plain;charset=utf-8");
        return formats;
    }
};

static void expect_plain_text(QMimeData const& mime_data, StringView expected)
{
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);
    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].name, "text/plain"sv);
    EXPECT_EQ(representations[0].data.get<ByteString>(), expected);
}

// Offers its text under several types, but answers only text/plain, as some password managers do on X11.
class PartlyAnsweredMimeData final : public QMimeData {
public:
    QStringList formats() const override
    {
        return { "text/plain", "text/plain;charset=utf-8", "text/plain;charset=UTF-8", "text/html" };
    }

    bool hasFormat(QString const& mime_type) const override { return formats().contains(mime_type); }

protected:
    QVariant retrieveData(QString const& mime_type, QMetaType) const override
    {
        if (mime_type == "text/plain")
            return QByteArray("secret");
        if (mime_type == "text/html")
            return QByteArray("<b>secret</b>");
        return {};
    }
};

}

TEST_CASE(pasting_an_image_reads_only_the_png)
{
    CountingMimeData mime_data;
    mime_data.setData("image/png", "png");
    mime_data.setData("image/jpeg", "jpeg");
    mime_data.setData("image/webp", "webp");
    mime_data.setData("image/eps", {});
    mime_data.setData("application/x-kde-suggestedfilename", "screenshot.png");
    mime_data.setUrls({ QUrl("https://example.org/") });
    for (int i = 0; i < 35; ++i)
        mime_data.setData(QStringLiteral("image/x-format-%1").arg(i), "image");

    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);
    EXPECT_EQ(mime_data.reads.size(), 2);
    EXPECT_EQ(mime_data.reads.count("text/uri-list"), 1);
    EXPECT_EQ(mime_data.reads.count("image/png"), 1);
    auto const& representations = item.system_clipboard_representations;
    VERIFY(!representations.is_empty());
    EXPECT_EQ(representations.first().name, "image/png"sv);
    EXPECT_EQ(representations.first().data.get<ByteString>(), "png"sv);
}

TEST_CASE(an_unsupported_offer_is_distinct_from_an_empty_clipboard)
{
    CountingMimeData mime_data;
    mime_data.setData("image/jpeg", "jpeg");

    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);
    EXPECT(mime_data.reads.isEmpty());
    auto const& representations = item.system_clipboard_representations;
    VERIFY(representations.size() == 1);
    EXPECT_EQ(representations.first().name, "image/jpeg"sv);
}

TEST_CASE(pasting_reads_html_and_png_as_offered)
{
    CountingMimeData mime_data;
    mime_data.setData("text/html;charset=utf-8", "<p>hello</p>");
    mime_data.setData("IMAGE/PNG", "png");
    mime_data.setData("text/rtf", "rtf");
    mime_data.setData("application/x-ladybird-web-custom-data", "custom");

    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);
    EXPECT_EQ(mime_data.reads.size(), 3);
    auto const& representations = item.system_clipboard_representations;
    VERIFY(representations.size() == 4);
    EXPECT_EQ(representations[0].name, "text/html;charset=utf-8"sv);
    EXPECT_EQ(representations[0].data.get<ByteString>(), "<p>hello</p>"sv);
    EXPECT_EQ(representations[1].name, "IMAGE/PNG"sv);
    EXPECT_EQ(representations[1].data.get<ByteString>(), "png"sv);
    EXPECT_EQ(representations[2].name, "text/rtf"sv);
    EXPECT_EQ(representations[3].name, Web::Clipboard::web_custom_data_format);
    EXPECT_EQ(representations[3].data.get<ByteString>(), "custom"sv);
}

TEST_CASE(pasting_a_local_file_skips_the_other_formats)
{
    QTemporaryFile file;
    VERIFY(file.open());
    file.close();
    CountingMimeData mime_data;
    mime_data.setUrls({ QUrl::fromLocalFile(file.fileName()) });
    mime_data.setData("image/png", "png");

    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);
    EXPECT_EQ(mime_data.reads.size(), 1);
    EXPECT_EQ(mime_data.reads.count("text/uri-list"), 1);
    auto const& representations = item.system_clipboard_representations;
    VERIFY(representations.size() == 1);
    EXPECT(representations.first().data.has<Web::HTML::SelectedFile>());
}

TEST_CASE(wayland_pastes_utf8_instead_of_escaped_bytes)
{
    WaylandMimeData mime_data;
    mime_data.setData("text/plain;charset=utf-8", "\xc3\xa1");
    mime_data.setData("text/plain", "\\C3\\A1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(wayland_pastes_utf8_instead_of_latin1)
{
    WaylandMimeData mime_data;
    mime_data.setData("text/plain;charset=utf-8", "\xc3\xa1");
    mime_data.setData("text/plain", "\xe1");
    mime_data.setData("UTF8_STRING", "\xc3\xa1");
    mime_data.setData("COMPOUND_TEXT", {});
    mime_data.setData("TEXT", "\xe1");
    mime_data.setData("STRING", "\xe1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(explicit_utf8_takes_precedence_over_bare_plain_text_regardless_of_spelling)
{
    QMimeData mime_data;
    mime_data.setData("text/plain", "\\C3\\A1");
    mime_data.setData("text/plain; charset=UTF-8", "\xc3\xa1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(utf8_string_takes_precedence_over_bare_plain_text)
{
    QMimeData mime_data;
    mime_data.setData("text/plain", "\xe1");
    mime_data.setData("UTF8_STRING", "\xc3\xa1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(utf8_string_alone_is_pasted_as_plain_text)
{
    QMimeData mime_data;
    mime_data.setData("UTF8_STRING", "\xc3\xa1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(a_declared_charset_takes_precedence_over_bare_plain_text)
{
    QMimeData mime_data;
    mime_data.setData("text/plain", "\\C3\\A1");
    mime_data.setData("text/plain;charset=ISO-8859-1", "\xe1");
    expect_plain_text(mime_data, "\xc3\xa1"sv);
}

TEST_CASE(text_offered_under_types_that_go_unanswered_is_pasted_once_from_the_answered_type)
{
    PartlyAnsweredMimeData mime_data;
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 2u);
    if (representations.size() != 2)
        return;

    EXPECT_EQ(representations[0].name, "text/plain"sv);
    EXPECT_EQ(representations[0].data.get<ByteString>(), "secret"sv);
    EXPECT_EQ(representations[1].name, "text/html"sv);
    EXPECT_EQ(representations[1].data.get<ByteString>(), "<b>secret</b>"sv);
}

TEST_CASE(text_under_a_type_spelled_another_way_is_read_as_offered)
{
    QMimeData mime_data;
    mime_data.setData("text/plain; charset=utf-8", "hello");
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].name, "text/plain"sv);
    EXPECT_EQ(representations[0].data.get<ByteString>(), "hello"sv);
}

TEST_CASE(text_in_another_charset_is_handed_over_as_utf8)
{
    QMimeData mime_data;
    mime_data.setData("text/plain;charset=ISO-8859-1", "caf\xe9");
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].name, "text/plain"sv);
    EXPECT_EQ(representations[0].data.get<ByteString>(), "caf\xc3\xa9"sv);
}

TEST_CASE(text_in_a_charset_that_is_not_known_gives_way_to_another_type)
{
    QMimeData mime_data;
    mime_data.setData("text/plain;charset=x-not-a-charset", "garbled");
    mime_data.setData("text/plain;charset=ISO-8859-1", "caf\xe9");
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].data.get<ByteString>(), "caf\xc3\xa9"sv);
}

TEST_CASE(a_utf8_type_is_read_before_a_type_in_another_charset)
{
    QMimeData mime_data;
    mime_data.setData("text/plain;charset=UTF-16LE", QByteArray("A\0B", 3));
    mime_data.setData("text/plain;charset=utf-8", "AB");
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].data.get<ByteString>(), "AB"sv);
}

TEST_CASE(text_cut_off_partway_through_a_character_gives_way_to_another_type)
{
    QMimeData mime_data;
    mime_data.setData("text/plain;charset=UTF-16LE", QByteArray("A\0B", 3));
    mime_data.setData("text/plain;charset=ISO-8859-1", "AB");
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].data.get<ByteString>(), "AB"sv);
}

TEST_CASE(text_labeled_utf8_that_is_not_valid_utf8_gives_way_to_another_type)
{
    QMimeData explicit_utf8;
    explicit_utf8.setData("text/plain;charset=utf-8", "\xc3");
    explicit_utf8.setData("text/plain;charset=ISO-8859-1", "\xe1");
    expect_plain_text(explicit_utf8, "\xc3\xa1"sv);

    QMimeData utf8_string;
    utf8_string.setData("UTF8_STRING", "\xff");
    utf8_string.setData("text/plain;charset=ISO-8859-1", "\xe1");
    expect_plain_text(utf8_string, "\xc3\xa1"sv);

    QMimeData lone_surrogate;
    lone_surrogate.setData("UTF8_STRING", "\xed\xa0\x80");
    lone_surrogate.setData("text/plain;charset=ISO-8859-1", "\xe1");
    expect_plain_text(lone_surrogate, "\xc3\xa1"sv);
}

TEST_CASE(text_labeled_utf8_that_is_not_valid_utf8_is_pasted_when_nothing_else_is_offered)
{
    QMimeData mime_data;
    mime_data.setData("UTF8_STRING", "\xff");
    expect_plain_text(mime_data, "\xff"sv);
}

TEST_CASE(complete_utf16_text_is_handed_over_as_utf8)
{
    QMimeData mime_data;
    mime_data.setData("text/plain;charset=UTF-16LE", QByteArray("A\0B\0", 4));
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].data.get<ByteString>(), "AB"sv);
}

TEST_CASE(empty_text_is_handed_over_once)
{
    QMimeData mime_data;
    mime_data.setData("text/plain", {});
    mime_data.setData("text/plain;charset=utf-8", {});
    auto item = Ladybird::clipboard_item_from_mime_data(mime_data);

    auto const& representations = item.system_clipboard_representations;
    EXPECT_EQ(representations.size(), 1u);
    if (representations.size() != 1)
        return;
    EXPECT_EQ(representations[0].name, "text/plain"sv);
    EXPECT(representations[0].data.get<ByteString>().is_empty());
}
