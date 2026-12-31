/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/IsolationKey.h>

using WebView::IsolationKey;

namespace {

using Document = NonnullRefPtr<WebView::CanonicalDocument>;

enum class IsOriginKeyed : u8 {
    No,
    Yes,
};

URL::URL parse_url(StringView url)
{
    return URL::Parser::basic_parse(url).release_value();
}

Document create_document_in(NonnullRefPtr<WebView::CanonicalBrowsingContext> browsing_context, StringView url, URL::Origin origin, IsOriginKeyed is_origin_keyed = IsOriginKeyed::No, Web::HTML::SandboxingFlagSet sandboxing_flags = {})
{
    auto agent = browsing_context->top_level_browsing_context().group()->obtain_similar_origin_window_agent(origin, is_origin_keyed == IsOriginKeyed::Yes);
    return WebView::CanonicalDocument::create({}, parse_url(url), move(origin), move(browsing_context), WebView::CanonicalWindow::create(move(agent)), sandboxing_flags, WebView::CanonicalDocument::IsInitialAboutBlank::No);
}

Document create_opaque_tab(StringView url, Optional<URL::Origin> const& source, Web::HTML::SandboxingFlagSet sandboxing_flags = {})
{
    auto browsing_context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    return create_document_in(move(browsing_context), url, URL::Origin::create_an_opaque_origin(source), IsOriginKeyed::No, sandboxing_flags);
}

Document create_tab(StringView url, IsOriginKeyed is_origin_keyed = IsOriginKeyed::No)
{
    auto browsing_context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    return create_document_in(move(browsing_context), url, parse_url(url).origin(), is_origin_keyed);
}

IsolationKey key_of_site(StringView url)
{
    return { URL::Site::obtain(parse_url(url).origin()) };
}

}

TEST_CASE(a_replacement_state_records_only_the_document_it_takes)
{
    auto original = WebView::CanonicalDocumentState::create({ 1, 2 });
    auto entry = WebView::CanonicalSessionHistoryEntry::create(original);
    WebView::CanonicalTraversable navigable { { 1, 3 }, entry };
    auto extension = create_tab("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv);
    original->record_populated_document(extension);
    VERIFY(original->held_extension_uuid.has_value());

    auto file = create_tab("file:///page.html"sv);
    file->determine_whether_it_is_local_file_content(nullptr, file->origin());
    navigable.populate_document(original, file);
    EXPECT(original->held_local_file_content);
    EXPECT(original->held_extension_uuid == extension->extension_uuid());

    Web::HTML::HistoryEntryUpdates updates {};
    updates.replacement_document_state = original->descriptor();
    updates.replacement_document_state->id = { 1, 4 };
    navigable.apply_history_entry_updates(*entry, updates);
    EXPECT(entry->document_state->populated_document == file);
    EXPECT(entry->document_state->held_local_file_content);
    EXPECT(!entry->document_state->held_extension_uuid.has_value());
}

TEST_CASE(a_document_of_a_tuple_origin_has_the_key_of_its_site_or_origin)
{
    auto url = "https://a.site.example/"sv;
    EXPECT(IsolationKey::for_document(create_tab(url), {}, {}) == key_of_site("https://b.site.example/"sv));
    EXPECT(IsolationKey::for_document(create_tab(url, IsOriginKeyed::Yes), {}, {}) == IsolationKey { parse_url(url).origin() });
}

TEST_CASE(only_an_empty_document_of_no_known_origin_has_no_key)
{
    auto site = parse_url("https://a.example/"sv).origin();
    EXPECT(!IsolationKey::for_document(create_opaque_tab("about:blank"sv, {}), {}, {}).has_value());
    EXPECT(!IsolationKey::for_document(create_opaque_tab("about:error"sv, {}), {}, {}).has_value());
    EXPECT(IsolationKey::for_document(create_opaque_tab("about:blank"sv, site), {}, {}) == key_of_site("https://a.example/"sv));

    auto unknown = create_opaque_tab("data:text/html,page"sv, {});
    EXPECT(IsolationKey::for_document(unknown, {}, {}) == IsolationKey { unknown->origin() });
}

TEST_CASE(a_document_has_the_key_of_the_process_of_its_creator)
{
    auto creator_origin = parse_url("https://a.example/"sv).origin();
    auto document = create_opaque_tab("data:text/html,page"sv, creator_origin);

    IsolationKey sandboxed { IsolationKey::SandboxedOrigin { creator_origin } };
    EXPECT(IsolationKey::for_document(document, creator_origin, sandboxed) == sandboxed);
    EXPECT(IsolationKey::for_document(document, creator_origin, {}) == key_of_site("https://a.example/"sv));
}

TEST_CASE(a_document_whose_opaque_creator_is_gone_has_a_key_of_its_own)
{
    auto creator_origin = URL::Origin::create_an_opaque_origin(parse_url("https://a.example/"sv).origin());
    auto document = create_opaque_tab("data:text/html,page"sv, creator_origin);

    EXPECT(IsolationKey::for_document(document, creator_origin, {}) == IsolationKey { document->origin() });
}

TEST_CASE(a_sandboxed_document_shares_no_key_with_its_origin)
{
    auto origin = parse_url("https://a.site.example/"sv).origin();
    auto document = create_opaque_tab("https://a.site.example/"sv, origin, Web::HTML::SandboxingFlagSet::SandboxedOrigin);

    EXPECT(IsolationKey::for_document(document, {}, key_of_site("https://a.site.example/"sv)) == IsolationKey { IsolationKey::SandboxedOrigin { origin } });
}

TEST_CASE(documents_with_access_a_site_must_not_get_have_keys_of_their_own)
{
    auto file = create_opaque_tab("file:///page.html"sv, {});
    file->determine_whether_it_is_local_file_content(nullptr, file->origin());
    EXPECT(IsolationKey::for_document(file, {}, {}) == IsolationKey { IsolationKey::LocalFiles {} });

    EXPECT(IsolationKey::for_document(create_opaque_tab("about:settings"sv, {}), {}, {}) == IsolationKey { IsolationKey::WebUI { "settings"_string } });

    auto uuid = "c0ffee00-0000-4000-8000-000000000001"sv;
    auto extension_page = create_tab("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv, IsOriginKeyed::Yes);
    EXPECT(IsolationKey::for_document(extension_page, {}, {}) == IsolationKey { IsolationKey::Extension { MUST(String::from_utf8(uuid)) } });
}

TEST_CASE(a_document_never_has_the_key_of_a_web_ui_or_extension_that_made_it)
{
    auto extension_origin = parse_url("moz-extension://c0ffee00-0000-4000-8000-000000000001/"sv).origin();
    auto document = create_opaque_tab("data:text/html,page"sv, extension_origin);

    IsolationKey web_ui { IsolationKey::WebUI { "settings"_string } };
    IsolationKey extension { IsolationKey::Extension { extension_origin.host().serialize() } };
    IsolationKey sandboxed { IsolationKey::SandboxedOrigin { extension_origin } };
    for (auto const& key : { web_ui, extension, sandboxed })
        EXPECT(IsolationKey::for_document(document, extension_origin, key) != key);

    IsolationKey local_files { IsolationKey::LocalFiles {} };
    EXPECT(IsolationKey::for_document(document, {}, local_files) == local_files);
}

TEST_CASE(a_process_hosts_only_documents_of_its_key)
{
    auto document = create_tab("https://a.example/"sv);
    document->determine_isolation_key({}, nullptr);

    EXPECT(IsolationKey::allows_hosting({}, document));
    EXPECT(IsolationKey::allows_hosting(key_of_site("https://a.example/"sv), document));
    EXPECT(!IsolationKey::allows_hosting(key_of_site("https://b.example/"sv), document));
    EXPECT(!IsolationKey::allows_hosting(IsolationKey { IsolationKey::LocalFiles {} }, document));
}

TEST_CASE(a_privileged_document_joins_only_a_process_of_its_key)
{
    auto extension_page = "moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv;
    auto local_file = create_opaque_tab("file:///page.html"sv, {});
    local_file->determine_whether_it_is_local_file_content(nullptr, local_file->origin());
    Document const documents[] {
        local_file,
        create_opaque_tab("about:settings"sv, {}),
        create_tab(extension_page, IsOriginKeyed::Yes),
        create_opaque_tab(extension_page, parse_url(extension_page).origin(), Web::HTML::SandboxingFlagSet::SandboxedOrigin),
    };
    for (auto const& document : documents) {
        document->determine_isolation_key({}, nullptr);
        EXPECT(IsolationKey::allows_hosting(document->isolation_key(), document));
        EXPECT(!IsolationKey::allows_hosting({}, document));
        EXPECT(!IsolationKey::allows_hosting(key_of_site("https://a.example/"sv), document));
    }
}

TEST_CASE(a_document_without_a_key_joins_a_privileged_process_only_if_it_is_empty)
{
    auto blank_page = create_opaque_tab("about:blank"sv, {});
    auto error_page = create_opaque_tab("about:error"sv, {});
    auto site = key_of_site("https://a.example/"sv);
    IsolationKey web_ui { IsolationKey::WebUI { "settings"_string } };

    EXPECT(IsolationKey::allows_hosting(site, blank_page));
    EXPECT(IsolationKey::allows_hosting(site, error_page));
    EXPECT(IsolationKey::allows_hosting(web_ui, blank_page));
    EXPECT(!IsolationKey::allows_hosting(web_ui, error_page));
}
