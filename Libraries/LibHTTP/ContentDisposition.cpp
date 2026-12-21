/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibHTTP/ContentDisposition.h>
#include <LibHTTP/HTTP.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/URL.h>

namespace HTTP {

static Vector<StringView> split_content_disposition_parameters(StringView value)
{
    Vector<StringView> parameters;
    bool in_quoted_string = false;
    bool escaped = false;
    size_t parameter_start = 0;

    for (size_t i = 0; i < value.length(); ++i) {
        auto ch = value[i];
        if (escaped) {
            escaped = false;
            continue;
        }

        if (in_quoted_string && ch == '\\') {
            escaped = true;
            continue;
        }

        if (ch == '"') {
            in_quoted_string = !in_quoted_string;
            continue;
        }

        if (ch != ';' || in_quoted_string)
            continue;

        parameters.append(value.substring_view(parameter_start, i - parameter_start).trim(HTTP_TAB_OR_SPACE, TrimMode::Both));
        parameter_start = i + 1;
    }

    parameters.append(value.substring_view(parameter_start).trim(HTTP_TAB_OR_SPACE, TrimMode::Both));
    return parameters;
}

static ByteString parse_content_disposition_parameter_value(StringView value)
{
    value = value.trim(HTTP_TAB_OR_SPACE, TrimMode::Both);
    if (!value.starts_with('"'))
        return value;

    StringBuilder builder;
    bool escaped = false;
    for (size_t i = 1; i < value.length(); ++i) {
        auto ch = value[i];
        if (escaped) {
            builder.append(ch);
            escaped = false;
            continue;
        }

        if (ch == '\\') {
            escaped = true;
            continue;
        }

        if (ch == '"')
            break;

        builder.append(ch);
    }
    return builder.to_byte_string();
}

static Optional<ByteString> parse_content_disposition_extended_filename(StringView value)
{
    auto decoded_value = parse_content_disposition_parameter_value(value);
    auto decoded_view = decoded_value.view();
    auto first_separator = decoded_view.find('\'');
    if (!first_separator.has_value())
        return URL::percent_decode(decoded_view);

    auto second_separator = decoded_view.find('\'', *first_separator + 1);
    if (!second_separator.has_value())
        return {};

    return URL::percent_decode(decoded_view.substring_view(*second_separator + 1));
}

ContentDisposition parse_content_disposition(HeaderList const& headers)
{
    auto header = headers.get("Content-Disposition"sv);
    if (!header.has_value())
        return {};

    auto parameters = split_content_disposition_parameters(header->view());
    if (parameters.is_empty())
        return {};

    ContentDisposition info;
    info.is_attachment = parameters.first().equals_ignoring_ascii_case("attachment"sv);

    Optional<ByteString> filename;
    Optional<ByteString> extended_filename;
    for (size_t i = 1; i < parameters.size(); ++i) {
        auto parameter = parameters[i];
        auto equals_index = parameter.find('=');
        if (!equals_index.has_value())
            continue;

        auto name = parameter.substring_view(0, *equals_index).trim(HTTP_TAB_OR_SPACE, TrimMode::Both);
        auto value = parameter.substring_view(*equals_index + 1);
        if (name.equals_ignoring_ascii_case("filename*"sv))
            extended_filename = parse_content_disposition_extended_filename(value);
        else if (name.equals_ignoring_ascii_case("filename"sv))
            filename = parse_content_disposition_parameter_value(value);
    }

    if (extended_filename.has_value() && !extended_filename->is_empty())
        info.filename = move(extended_filename);
    else if (filename.has_value() && !filename->is_empty())
        info.filename = move(filename);
    return info;
}

}
