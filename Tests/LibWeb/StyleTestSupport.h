/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "TestPageClient.h"
#include <LibGfx/RustFFI.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/Page/Page.h>

// NB: Each test file has its own copies of these, as it has of what TestPageClient.h defines.
namespace {

GC::Ref<Web::DOM::Document> create_document()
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

Gfx::FFI::FontFacts const& first_available_font(Web::CSS::ComputedValues const& style)
{
    auto const& values = *static_cast<Web::CSS::ComputedValues::FontValues const*>(style.style_group_payload(Web::CSS::StyleGroupIndex::FontValues));
    return *static_cast<Gfx::FFI::FontFacts const*>(values.resolved_first_available_font);
}

[[maybe_unused]] Utf16FlyString family_of_first_available_font(Web::CSS::ComputedValues const& style)
{
    return reinterpret_cast<Gfx::FFI::TypefaceFacts const*>(first_available_font(style).typeface)->family;
}

}
