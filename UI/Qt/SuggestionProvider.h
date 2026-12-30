/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/Autocomplete.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/Omnibox.h>

namespace Ladybird {

class Tab;

// Makes the suggestions of a location bar from extension keywords, browsing history, bookmarks and the search engine.
class SuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    SuggestionProvider(Tab&, WebView::IsPrivate);
    virtual ~SuggestionProvider() override;

    static void default_suggestion_changed(u64 load_serial, String const&);
    static void suggestions_changed(u64 view_id, u64 load_serial, u64 query_id, Vector<WebView::ExtensionOmnibox::Suggestion>);

    virtual void query(WebView::AutocompleteQueryID, String, size_t max_suggestions) override;
    virtual void cancel() override;
    virtual bool accept_extension_input(String const&, Optional<u64>, u64 suggestion_id) override;
    virtual void delete_extension_suggestion(u64 suggestion_id) override;
    virtual bool extension_input_needs_refresh() const override { return !m_extension_input.has_value(); }
    virtual void record_engagement(WebView::OmniboxEngagement) override;

private:
    struct ExtensionInput {
        u64 view_id;
        u64 load_serial;
        WebView::AutocompleteQueryID query_id;
        Vector<WebView::AutocompleteSuggestion> suggestions;
    };
    void end_extension_input(bool cancelled = true);

    Tab& m_tab;
    WebView::IsPrivate m_is_private;
    Optional<ExtensionInput> m_extension_input;
    WebView::Autocomplete m_autocomplete;
};

}
