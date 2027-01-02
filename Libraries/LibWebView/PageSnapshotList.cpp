/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/Base64.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <AK/QuickSort.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTextCodec/Decoder.h>
#include <LibTextCodec/Encoder.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BuildInformation.h>
#include <LibWebView/PageSnapshotList.h>
#include <LibWebView/SavedPage.h>

namespace WebView::PageSnapshotList {

static constexpr auto page_extension = "page"sv;
static constexpr auto description_extension = "json"sv;

static ByteString const& directory()
{
    static auto& directory = *new ByteString(LexicalPath::join(Application::profile().paths().cache, "PageSnapshotList"sv).string());
    return directory;
}

static ByteString path_of(StringView name, StringView extension)
{
    return LexicalPath::join(directory(), ByteString::formatted("{}.{}", name, extension)).string();
}

static ErrorOr<NonnullOwnPtr<Core::File>> create_private_file(ByteString const& path)
{
    return Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew, 0600);
}

static void remove_files_of(StringView name)
{
    for (auto extension : { page_extension, description_extension }) {
        auto path = path_of(name, extension);
        if (!FileSystem::exists(path))
            continue;
        if (auto result = FileSystem::remove(path, FileSystem::RecursionMode::Disallowed); result.is_error())
            warnln("Unable to remove the page snapshot {}: {}", path, result.error());
    }
}

static ErrorOr<JsonObject> read_description(StringView name)
{
    auto file = TRY(Core::File::open(path_of(name, description_extension), Core::File::OpenMode::Read));
    auto description = TRY(JsonValue::from_string(TRY(file->read_until_eof())));
    if (!description.is_object())
        return Error::from_string_literal("its description is no object");
    return move(description.as_object());
}

// NB: A file says what it has of each object, but not what that means to the build that wrote it.
static bool is_of_this_build(JsonObject const& description)
{
    return description.get_string("version"sv) == BROWSER_VERSION ""sv && description.get_string("commit"sv) == LADYBIRD_COMMIT;
}

ErrorOr<void> add(SavedPage& page, URL::URL const& url, Utf16String const& title)
{
    auto contents = TRY(page.file->read_until_eof());
    auto now = UnixDateTime::now().milliseconds_since_epoch();

    JsonArray headers;
    for (auto const& header : *page.response_headers) {
        JsonArray name_and_value;
        name_and_value.must_append(TextCodec::isomorphic_decode(header.name));
        name_and_value.must_append(TextCodec::isomorphic_decode(header.value));
        headers.must_append(move(name_and_value));
    }

    JsonObject description;
    description.set("version"sv, BROWSER_VERSION ""sv);
    description.set("commit"sv, LADYBIRD_COMMIT);
    description.set("millisecondsSinceEpoch"sv, now);
    description.set("title"sv, title.to_utf8());
    description.set("url"sv, url.serialize());
    description.set("creationURL"sv, page.creation_url.serialize());
    description.set("responseStatus"sv, page.response_status);
    description.set("responseHeaders"sv, move(headers));
    description.set("key"sv, TRY(encode_base64(page.key)));

    TRY(Core::Directory::create(directory(), Core::Directory::CreateDirectories::Yes, 0700));
    auto name = ByteString::number(now);
    auto page_file = TRY(create_private_file(path_of(name, page_extension)));
    ArmedScopeGuard remove_unfinished_files = [&] { remove_files_of(name); };
    TRY(page_file->write_until_depleted(contents));
    auto description_file = TRY(create_private_file(path_of(name, description_extension)));
    auto serialized_description = description.serialized();
    TRY(description_file->write_until_depleted(serialized_description.bytes()));
    remove_unfinished_files.disarm();
    return {};
}

static Vector<ByteString> names_of_all()
{
    Vector<ByteString> names;
    Core::DirIterator files { directory(), Core::DirIterator::SkipDots };
    while (files.has_next()) {
        LexicalPath path { files.next_path() };
        if (path.extension() == page_extension)
            names.append(path.title());
    }
    quick_sort(names, [](auto const& a, auto const& b) { return a > b; });
    return names;
}

String to_json()
{
    JsonArray snapshots;
    for (auto const& name : names_of_all()) {
        auto description = read_description(name);
        auto size = FileSystem::size_from_stat(path_of(name, page_extension));
        if (description.is_error() || size.is_error())
            continue;
        JsonObject snapshot;
        snapshot.set("name"sv, name.view());
        for (auto key : { "millisecondsSinceEpoch"sv, "title"sv, "url"sv })
            snapshot.set(key, description.value().get(key).value_or({}));
        snapshot.set("size"sv, size.value());
        snapshot.set("isOfThisBuild"sv, is_of_this_build(description.value()));
        snapshots.must_append(move(snapshot));
    }
    return snapshots.serialized();
}

static bool is_isomorphic_string(JsonValue const& value)
{
    return value.is_string() && all_of(value.as_string().code_points(), [](u32 code_point) { return code_point <= 0xff; });
}

ErrorOr<SnapshotToLoad> open(StringView name)
{
    auto description = TRY(read_description(name));
    if (!is_of_this_build(description))
        return Error::from_string_literal("it was made by another build");

    auto url = URL::Parser::basic_parse(description.get_string("url"sv).value_or({}));
    auto creation_url = URL::Parser::basic_parse(description.get_string("creationURL"sv).value_or({}));
    auto response_status = description.get_integer<u16>("responseStatus"sv);
    auto response_headers = description.get_array("responseHeaders"sv);
    auto key_bytes = TRY(decode_base64(description.get_string("key"sv).value_or({})));
    Web::SavedPageKey key;
    if (!url.has_value() || !creation_url.has_value() || !response_status.has_value() || !response_headers.has_value() || key_bytes.size() != key.size())
        return Error::from_string_literal("its description is damaged");
    key_bytes.bytes().copy_to(key);

    auto headers = HTTP::HeaderList::create();
    for (auto const& header : response_headers->values()) {
        if (!header.is_array() || header.as_array().size() != 2 || !is_isomorphic_string(header.as_array()[0]) || !is_isomorphic_string(header.as_array()[1]))
            return Error::from_string_literal("its description is damaged");
        headers->append({ TextCodec::isomorphic_encode(header.as_array()[0].as_string()), TextCodec::isomorphic_encode(header.as_array()[1].as_string()) });
    }

    auto file = TRY(Core::File::open(path_of(name, page_extension), Core::File::OpenMode::Read));
    auto page = adopt_ref(*new SavedPage(*url, creation_url.release_value(), *response_status, move(headers), move(file), key));
    return SnapshotToLoad { url.release_value(), move(page) };
}

void remove_all()
{
    for (auto const& name : names_of_all())
        remove_files_of(name);
}

}
