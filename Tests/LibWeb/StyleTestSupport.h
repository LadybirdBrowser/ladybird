/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "TestPageClient.h"
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Dump.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/Page/Page.h>

// NB: Each test file has its own copies of these, as it has of what TestPageClient.h defines.
namespace {

[[maybe_unused]] GC::Ref<Web::DOM::Document> create_document()
{
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto client = GC::Heap::the().allocate<TestPageClient>();
    auto page = Web::Page::create(client);
    client->m_page = page.ptr();
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page->set_top_level_traversable(traversable);
    auto document = GC::Ref { *traversable->active_document() };
    if (!document->body())
        document->populate_with_html_head_and_body();
    return document;
}

[[maybe_unused]] Utf16FlyString family_of_first_font(Web::DOM::Element const& element)
{
    auto fonts = Web::inspect_element(element, {}, WebView::DOMNodeProperties::Type::UsedFonts, false, false);
    if (fonts.as_array().is_empty())
        return {};
    return Utf16FlyString::from_utf8(fonts.as_array().at(0).as_object().get_string("name"sv).value());
}

}
