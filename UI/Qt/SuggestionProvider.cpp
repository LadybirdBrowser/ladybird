/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/ExtensionOmnibox.h>
#include <QApplication>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/SuggestionProvider.h>
#include <UI/Qt/Tab.h>

namespace Ladybird {

SuggestionProvider::SuggestionProvider(Tab& tab, WebView::IsPrivate is_private)
    : m_tab(tab)
    , m_is_private(is_private)
    , m_autocomplete(Application::the(), is_private)
{
    m_autocomplete.on_autocomplete_query_complete = [this](auto query_id, auto suggestions, auto kind) {
        if (on_suggestions)
            on_suggestions(query_id, move(suggestions), kind);
    };
}

static Optional<Hub::ExtensionKeyword const&> keyword_for(StringView query, WebView::IsPrivate is_private)
{
    auto* hub = HubConnection::the_if_connected();
    auto keyword = WebView::ExtensionOmnibox::keyword_of(query);
    if (!hub || keyword.is_empty())
        return {};
    for (auto const& entry : hub->extension_keywords()) {
        if (keyword == entry.keyword && (is_private == WebView::IsPrivate::No || entry.runs_in_private_windows))
            return entry;
    }
    return {};
}

void SuggestionProvider::query(WebView::AutocompleteQueryID query_id, String query, size_t max_suggestions)
{
    if (auto keyword = keyword_for(query, m_is_private); keyword.has_value()) {
        m_autocomplete.cancel_pending_query();
        m_keyword_owner = keyword->load_serial;
        Vector<WebView::AutocompleteSuggestion> suggestions;
        suggestions.append({
            .source = WebView::AutocompleteSuggestionSource::Extension,
            .text = move(query),
            .title = keyword->display_name,
            .subtitle = {},
            .favicon_png = {},
            .highlight_input = {},
            .is_verbatim = true,
        });
        on_suggestions(query_id, move(suggestions), WebView::AutocompleteResultKind::Final);
        return;
    }
    m_keyword_owner = {};
    auto bookmarks = Application::bookmarks().suggestions_for(query, max_suggestions);
    m_autocomplete.query_autocomplete_engine(query_id, move(query), max_suggestions, move(bookmarks));
}

void SuggestionProvider::cancel()
{
    m_keyword_owner = {};
    m_autocomplete.cancel_pending_query();
}

bool SuggestionProvider::accept_extension_input(String const& query)
{
    auto keyword = keyword_for(query, m_is_private);
    if (!keyword.has_value())
        return false;
    // An extension could have reloaded or a different one taken its keyword since we displayed the row.
    if (m_keyword_owner.has_value() && *m_keyword_owner != keyword->load_serial)
        return true;
    if (m_tab.is_loaded()) {
        auto modifiers = QApplication::keyboardModifiers();
        auto disposition = !(modifiers & Qt::AltModifier) ? "currentTab"_string
            : modifiers & Qt::ShiftModifier               ? "newBackgroundTab"_string
                                                          : "newForegroundTab"_string;
        HubConnection::the().async_view_extension_omnibox_entered(m_tab.view().view_id(), keyword->load_serial, query, move(disposition));
    }
    return true;
}

void SuggestionProvider::record_engagement(WebView::OmniboxEngagement engagement)
{
    m_autocomplete.record_engagement(move(engagement));
}

}
