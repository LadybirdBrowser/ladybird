/*
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf8View.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/SearchEngine.h>

namespace WebView {

String SearchEngine::format_search_query_for_display(StringView query) const
{
    static constexpr auto MAX_SEARCH_STRING_LENGTH = 32;

    Utf8View query_view { query };
    auto is_truncated = query_view.length() > MAX_SEARCH_STRING_LENGTH;
    if (is_truncated)
        query_view = query_view.unicode_substring_view(0, MAX_SEARCH_STRING_LENGTH);

    return MUST(String::formatted("Search {} for “{}{}”", name, query_view.as_string(), is_truncated ? "…"sv : ""sv));
}

String SearchEngine::format_search_query_for_navigation(StringView query) const
{
    return MUST(query_url.replace("%s"sv, URL::percent_encode(query, URL::PercentEncodeSet::Component), ReplaceMode::All));
}

Optional<URL::URL> SearchEngine::suggestions_url_for_query(StringView query) const
{
    if (!suggestions_url.has_value())
        return {};
    return URL::Parser::basic_parse(MUST(suggestions_url->replace("%s"sv, URL::percent_encode(query, URL::PercentEncodeSet::Component), ReplaceMode::All)));
}

}
