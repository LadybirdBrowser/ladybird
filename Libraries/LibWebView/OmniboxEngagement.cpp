/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/StringBuilder.h>
#include <LibWebView/OmniboxEngagement.h>
#include <LibWebView/URL.h>

namespace WebView {

static String normalize_text(StringView input)
{
    auto folded = MUST(MUST(String::from_utf8(input.trim_whitespace())).to_casefold());
    StringBuilder builder;
    bool in_whitespace = false;

    for (auto code_unit : folded.bytes_as_string_view()) {
        if (is_ascii_space(code_unit)) {
            in_whitespace = true;
            continue;
        }
        if (in_whitespace && !builder.is_empty())
            builder.append(' ');
        in_whitespace = false;
        builder.append(code_unit);
    }

    return MUST(builder.to_string());
}

String normalize_omnibox_input(StringView input, OmniboxDestinationKind destination_kind)
{
    auto normalized = normalize_text(input);
    if (destination_kind == OmniboxDestinationKind::Search)
        return normalized;

    auto view = normalized.bytes_as_string_view();
    if (auto scheme_end = view.find("://"sv); scheme_end.has_value())
        view = view.substring_view(*scheme_end + 3);
    if (view.starts_with("www."sv, CaseSensitivity::CaseInsensitive))
        view = view.substring_view(4);
    return MUST(String::from_utf8(view));
}

String normalize_omnibox_destination(StringView destination, OmniboxDestinationKind destination_kind)
{
    if (destination_kind == OmniboxDestinationKind::Search)
        return normalize_text(destination);

    // NB: The destination is learned under the URL that the location bar navigates to for the same text, so that the
    //     two never disagree. Text that the bar hands to another application or searches for is not a URL destination.
    auto classified = classify_user_input_ignoring_local_files(destination);
    if (classified.classification != UserInputClassification::InternalURL || !classified.url.has_value())
        return {};
    auto const& url = classified.url;
    // NB: As with history, other schemes are not learned from. An extension's pages, for one, go away with its UUID.
    if (!url->scheme().is_one_of("about"sv, "data"sv, "file"sv, "http"sv, "https"sv, "resource"sv))
        return {};
    return url->serialize();
}

}
