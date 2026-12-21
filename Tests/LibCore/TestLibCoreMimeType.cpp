/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Vector.h>
#include <LibCore/MimeData.h>
#include <LibTest/TestCase.h>

static void check_filename_mimetype(Vector<StringView> const& filepaths, StringView expected_mime_type)
{
    for (auto const& filename : filepaths) {
        auto const& guessed_mime_type = Core::guess_mime_type_based_on_filename(filename);
        EXPECT_EQ(guessed_mime_type, expected_mime_type);
    }
}

auto text_plain_filenames = Vector {
    "main.c"sv,
    "settings.ini"sv,
    "hello.txt"sv,
    "CMakeList.txt"sv,
};
auto html_filenames = Vector {
    "about.html"sv,
    "send-data-blob.htm"sv,
    "dir/settings.html"sv,
};
auto xhtml_filenames = Vector {
    "about.xhtml"sv,
    "content.xht"sv,
};
auto gzip_filenames = Vector {
    "download.iso.gz"sv,
    "backup.gzip"sv,
    "hello.html.gz"sv,
};
auto markdown_filenames = Vector {
    "README.md"sv,
    "changelog.md"sv,
    "changelog.markdown"sv,
};
auto shell_filenames = Vector {
    "script.sh"sv,
};

TEST_CASE(various_types_guessed)
{
    check_filename_mimetype(text_plain_filenames, "text/plain"sv);
    check_filename_mimetype(html_filenames, "text/html"sv);
    check_filename_mimetype(xhtml_filenames, "application/xhtml+xml"sv);
    check_filename_mimetype(gzip_filenames, "application/gzip"sv);
    check_filename_mimetype(markdown_filenames, "text/markdown"sv);
    check_filename_mimetype(shell_filenames, "text/x-shellscript"sv);
    check_filename_mimetype(Vector { "app.js"sv, "module.mjs"sv }, "text/javascript"sv);

    // Images
    check_filename_mimetype(Vector { "image.png"sv }, "image/png"sv);
    check_filename_mimetype(Vector { "smiley.jpg"sv, "apple.jpeg"sv }, "image/jpeg"sv);
    check_filename_mimetype(Vector { "cats.webp"sv }, "image/webp"sv);
    check_filename_mimetype(Vector { "dogs.avif"sv }, "image/avif"sv);
    check_filename_mimetype(Vector { "photo.heif"sv }, "image/heif"sv);
}

TEST_CASE(binary_file_extension)
{
    EXPECT_EQ(Core::mime_type_from_filename("data.BIN"sv), Optional<StringView> { "application/octet-stream"sv });
    EXPECT(!Core::mime_type_from_filename("data.unknownext"sv).has_value());
    EXPECT_EQ(Core::common_extension_for_mime_type("application/octet-stream"sv), Optional<StringView> { ".bin"sv });
    EXPECT(Core::mime_type_for_upload("data.BIN"sv).is_empty());
}

TEST_CASE(upload_mime_type)
{
    for (auto name : { "settings.INI"sv, "scan.jb2"sv, "scan.jbig2"sv, "picture.pam"sv, "audio.qoa"sv }) {
        EXPECT(Core::mime_type_for_upload(name).is_empty());
        EXPECT_NE(Core::guess_mime_type_based_on_filename(name), "application/octet-stream"sv);
    }

    EXPECT(Core::mime_type_for_upload("disk.iso"sv).is_empty());
    EXPECT(Core::mime_type_for_upload("README"sv).is_empty());
    EXPECT_EQ(Core::mime_type_for_upload("settings.ini.txt"sv), "text/plain"sv);
    EXPECT_EQ(Core::mime_type_for_upload("main.cpp"sv), "text/plain"sv);
    EXPECT_EQ(Core::mime_type_for_upload("clip.MOV"sv), "video/quicktime"sv);
}

TEST_CASE(uploaded_file_types)
{
    check_filename_mimetype(Vector { "clip.3gp"sv }, "video/3gpp"sv);
    check_filename_mimetype(Vector { "clip.mov"sv, "recording.MOV"sv }, "video/quicktime"sv);
    check_filename_mimetype(Vector { "clip.mpg"sv, "clip.mpeg"sv }, "video/mpeg"sv);
    check_filename_mimetype(Vector { "clip.wmv"sv }, "video/x-ms-wmv"sv);
    check_filename_mimetype(Vector { "track.aac"sv }, "audio/aac"sv);

    check_filename_mimetype(Vector { "report.doc"sv }, "application/msword"sv);
    check_filename_mimetype(Vector { "report.docx"sv }, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"sv);
    check_filename_mimetype(Vector { "budget.xls"sv }, "application/vnd.ms-excel"sv);
    check_filename_mimetype(Vector { "budget.xlsx"sv }, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"sv);
    check_filename_mimetype(Vector { "slides.ppt"sv }, "application/vnd.ms-powerpoint"sv);
    check_filename_mimetype(Vector { "slides.pptx"sv }, "application/vnd.openxmlformats-officedocument.presentationml.presentation"sv);
    check_filename_mimetype(Vector { "report.odt"sv }, "application/vnd.oasis.opendocument.text"sv);
    check_filename_mimetype(Vector { "budget.ods"sv }, "application/vnd.oasis.opendocument.spreadsheet"sv);
    check_filename_mimetype(Vector { "slides.odp"sv }, "application/vnd.oasis.opendocument.presentation"sv);
    check_filename_mimetype(Vector { "diagram.odg"sv }, "application/vnd.oasis.opendocument.graphics"sv);

    check_filename_mimetype(Vector { "book.epub"sv }, "application/epub+zip"sv);
    check_filename_mimetype(Vector { "message.eml"sv }, "message/rfc822"sv);
    check_filename_mimetype(Vector { "event.ics"sv }, "text/calendar"sv);
    check_filename_mimetype(Vector { "contact.vcf"sv }, "text/vcard"sv);
    check_filename_mimetype(Vector { "data.tsv"sv }, "text/tab-separated-values"sv);
    check_filename_mimetype(Vector { "app.jar"sv }, "application/java-archive"sv);
    check_filename_mimetype(Vector { "backup.tar"sv }, "application/x-tar"sv);
    check_filename_mimetype(Vector { "backup.tar.xz"sv }, "application/x-xz"sv);
    check_filename_mimetype(Vector { "console.log"sv, "query.sql"sv }, "application/octet-stream"sv);
}
