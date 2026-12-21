/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Resource.h>
#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibFetch/Loader/LocalResources.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Loader/FileResponseHeaders.h>

namespace Web {

static ErrorOr<ByteBuffer, ByteString> copy_bytes(ReadonlyBytes bytes)
{
    auto buffer = ByteBuffer::copy(bytes);
    if (buffer.is_error())
        return ByteString::formatted("{}", buffer.error());
    return buffer.release_value();
}

ErrorOr<LocalResource, ByteString> load_about_page(URL::URL const& url)
{
    // The scripts of a page that ENUMERATE_INTERNAL_URLS does not list would not run for a user who disabled scripting.
    // That is easy to miss, so such a page does not load at all.
    if (URL::is_webui_url(url)) {
        auto resource = Core::Resource::load_from_uri(ByteString::formatted("resource://ladybird/about-pages/{}.html", url.serialize_path()));
        if (!resource.is_error()) {
            auto data = TRY(copy_bytes(resource.value()->data()));
            return LocalResource {
                .data = move(data),
                .response_headers = HTTP::HeaderList::create({ { "Content-Type"sv, "text/html; charset=UTF-8"sv } }),
            };
        }
    }

    return ByteString::formatted("No such about page: {}", URL::percent_decode(url.serialize_path()));
}

static Optional<ByteString> resource_uri_of(URL::URL const& url)
{
    if (!url.host().has_value())
        return {};

    auto host = URL::percent_decode(url.serialized_host());
    if (host.is_empty() || host.is_one_of("."sv, ".."sv) || host.contains('/') || host.contains('\\') || host.contains('\0'))
        return {};

    auto path = URL::percent_decode(url.serialize_path());
    if (path.contains('\0'))
        return {};

    return ByteString::formatted("resource://{}{}", host, path);
}

ErrorOr<LocalResource, ByteString> load_resource(URL::URL const& url)
{
    auto resource_uri = resource_uri_of(url);
    if (!resource_uri.has_value())
        return ByteString::formatted("No such resource: {}", url);

    auto resource = Core::Resource::load_from_uri(*resource_uri);
    if (resource.is_error())
        return ByteString::formatted("{}", resource.error());
    auto resource_value = resource.release_value();

    if (resource_value->is_directory()) {
        auto directory_url = URL::Parser::basic_parse(resource_value->file_url());
        VERIFY(directory_url.has_value());

        auto page = load_file_directory_page(directory_url.release_value());
        if (page.is_error())
            return ByteString::formatted("{}", page.error());
        auto data = TRY(copy_bytes(page.value().bytes()));
        return LocalResource {
            .data = move(data),
            .response_headers = HTTP::HeaderList::create({ { "Content-Type"sv, "text/html"sv } }),
        };
    }

    auto data = TRY(copy_bytes(resource_value->data()));
    auto response_headers = response_headers_for_resource(url.file_path(), data.size(), resource_value->modified_time());
    return LocalResource {
        .data = move(data),
        .response_headers = move(response_headers),
    };
}

}
