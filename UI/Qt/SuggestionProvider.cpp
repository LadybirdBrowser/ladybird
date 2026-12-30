/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <QApplication>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/SuggestionProvider.h>
#include <UI/Qt/Tab.h>

namespace Ladybird {

static Vector<SuggestionProvider*>& providers()
{
    static NeverDestroyed<Vector<SuggestionProvider*>> instances;
    return *instances;
}

SuggestionProvider::SuggestionProvider(Tab& tab, WebView::IsPrivate is_private)
    : m_tab(tab)
    , m_is_private(is_private)
    , m_autocomplete(Application::the(), is_private)
{
    providers().append(this);
    m_autocomplete.on_autocomplete_query_complete = [this](auto query_id, auto suggestions, auto kind) {
        if (on_suggestions)
            on_suggestions(query_id, move(suggestions), kind);
    };
}

SuggestionProvider::~SuggestionProvider()
{
    providers().remove_first_matching([this](auto* provider) { return provider == this; });
}

void SuggestionProvider::end_extension_input()
{
    m_extension_input = {};
}

void SuggestionProvider::default_suggestion_changed(u64 load_serial, String const& description)
{
    for (auto* provider : providers()) {
        if (!provider->m_extension_input.has_value() || provider->m_extension_input->load_serial != load_serial)
            continue;
        auto& input = *provider->m_extension_input;
        input.suggestions.first().title = description;
        provider->on_suggestions(input.query_id, input.suggestions, WebView::AutocompleteResultKind::Final);
    }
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
        m_extension_input = ExtensionInput { keyword->load_serial, query_id, {} };
        auto& suggestions = m_extension_input->suggestions;
        suggestions.append({
            .source = WebView::AutocompleteSuggestionSource::Extension,
            .text = move(query),
            .title = keyword->description,
            .subtitle = {},
            .favicon_png = {},
            .highlight_input = {},
            .is_verbatim = true,
            .extension_load_serial = keyword->load_serial,
        });
        on_suggestions(query_id, suggestions, WebView::AutocompleteResultKind::Final);
        return;
    }
    end_extension_input();
    auto bookmarks = Application::bookmarks().suggestions_for(query, max_suggestions);
    m_autocomplete.query_autocomplete_engine(query_id, move(query), max_suggestions, move(bookmarks));
}

void SuggestionProvider::cancel()
{
    end_extension_input();
    m_autocomplete.cancel_pending_query();
}

bool SuggestionProvider::accept_extension_input(String const& query, Optional<u64> expected_load_serial)
{
    auto keyword = keyword_for(query, m_is_private);
    if (!keyword.has_value())
        return expected_load_serial.has_value();
    if (expected_load_serial.has_value() && *expected_load_serial != keyword->load_serial)
        return true;
    // An extension could have reloaded or a different one taken its keyword since we displayed the row.
    if (m_extension_input.has_value() && m_extension_input->load_serial != keyword->load_serial)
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
