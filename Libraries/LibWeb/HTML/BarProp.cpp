/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/bar_prop.rs.
bool web_html_bar_prop_top_level_browsing_context_is_popup(BrowsingContext*);
}

bool web_html_bar_prop_top_level_browsing_context_is_popup(BrowsingContext* browsing_context)
{
    auto top_level_browsing_context = browsing_context->top_level_browsing_context();
    return top_level_browsing_context && top_level_browsing_context->is_popup() == TokenizedFeature::Popup::Yes;
}

}
