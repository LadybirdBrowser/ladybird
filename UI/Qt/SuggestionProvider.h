/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/Autocomplete.h>
#include <LibWebView/Omnibox.h>

namespace Ladybird {

class Tab;

// Makes the suggestions of a location bar from extension keywords, browsing history, bookmarks and the search engine.
class SuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    SuggestionProvider(Tab&, WebView::IsPrivate);
    virtual ~SuggestionProvider() override = default;

    virtual void query(WebView::AutocompleteQueryID, String, size_t max_suggestions) override;
    virtual void cancel() override;
    virtual bool accept_extension_input(String const&) override;
    virtual void record_engagement(WebView::OmniboxEngagement) override;

private:
    Tab& m_tab;
    WebView::IsPrivate m_is_private;
    Optional<u64> m_keyword_owner;
    WebView::Autocomplete m_autocomplete;
};

}
