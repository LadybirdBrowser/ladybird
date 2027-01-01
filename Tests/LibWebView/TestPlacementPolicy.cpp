/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <LibFileSystem/FileSystem.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/Extension.h>
#include <LibWebView/IsolationKey.h>
#include <LibWebView/WebContentClient.h>

using WebView::DocumentCreator;
using WebView::IsolationKey;
using WebView::TabProcesses;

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
    auto tab = create_document_in(move(browsing_context), url, parse_url(url).origin(), is_origin_keyed);
    tab->determine_isolation_key({});
    return tab;
}

Document create_iframe(StringView url, URL::Origin origin)
{
    auto parent = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
    WebView::CanonicalNavigableContainer embedder {
        .node_document = parent.document,
        .element = { .is_in_document_tree = true, .local_name = "iframe"_utf16_fly_string },
        .reported_node_document_policy_container = {},
    };
    auto browsing_context = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(parent.document.ptr(), embedder, *parent.browsing_context->group(), {}, {}).browsing_context;
    return create_document_in(move(browsing_context), url, move(origin));
}

struct Renderer {
    Renderer()
        : app(MUST(environment.create_application()))
        , transport(MUST(IPC::Transport::create_paired()))
        , client(adopt_ref(*new WebView::WebContentClient(move(transport.local), app->default_session(), app->allocate_page_id(), app->allocate_ui_process_cross_process_id())))
    {
    }

    Test::HeadlessTestEnvironment environment { "TestPlacementPolicy"sv };
    NonnullOwnPtr<Test::HeadlessApplication> app;
    IPC::Transport::Paired transport;
    NonnullRefPtr<WebView::WebContentClient> client;

    void host(WebView::CanonicalDocument const& document)
    {
        VERIFY(client->prepare_to_host(document, WebView::WebContentClient::ProcessUse::Reuse));
        client->did_host_document(document);
    }

    bool can_share_with(WebView::CanonicalDocument const& document, TabProcesses setting) const
    {
        auto tabs = app->settings().tab_settings();
        tabs.tab_processes = setting;
        app->settings().set_tab_settings(tabs);
        return WebView::WebContentClient::process_to_share_tabs_with(document, client->session()) == client;
    }
};

IsolationKey key_of_site(StringView url)
{
    return { URL::Site::obtain(parse_url(url).origin()) };
}

}

TEST_CASE(an_extension_key_alone_does_not_make_a_page_host)
{
    Renderer renderer;
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(renderer.app->load_extension(path));
    auto document = create_tab(extension->base_url().serialize());
    VERIFY(renderer.client->prepare_to_host(document, WebView::WebContentClient::ProcessUse::New));

    EXPECT(renderer.client->hosted_extension() == extension);
    EXPECT(!WebView::WebContentClient::process_hosting_extension({ IsolationKey::Extension { extension->uuid() } }, WebView::Application::default_session()));
}

TEST_CASE(tab_sharing_skips_about_blank_and_counts_error_pages)
{
    Renderer renderer;
    auto tab = create_tab("https://a.example/"sv);
    EXPECT(renderer.client->can_reuse_for_first_document_of_tab(tab));

    auto blank = create_document_in(tab->browsing_context(), "about:blank"sv, tab->origin());
    blank->determine_isolation_key(tab->as_creator());
    VERIFY(blank->isolation_key().has_value());
    renderer.host(blank);
    EXPECT(renderer.client->can_reuse_for_first_document_of_tab(tab));
    EXPECT(!renderer.can_share_with(tab, TabProcesses::PerOrigin));

    auto error = create_opaque_tab("about:error"sv, {});
    error->determine_isolation_key({});
    VERIFY(!error->isolation_key().has_value());
    renderer.host(error);
    EXPECT(!renderer.client->can_reuse_for_first_document_of_tab(tab));

    renderer.host(tab);
    EXPECT(!renderer.can_share_with(tab, TabProcesses::PerSite));
}

TEST_CASE(tabs_share_by_origin_or_by_site)
{
    Renderer renderer;
    renderer.host(create_tab("https://a.site.example/"sv));

    auto same_origin = create_tab("https://a.site.example/other"sv);
    EXPECT(!renderer.can_share_with(same_origin, TabProcesses::PerTab));
    EXPECT(renderer.can_share_with(same_origin, TabProcesses::PerOrigin));
    EXPECT(renderer.can_share_with(same_origin, TabProcesses::PerSite));

    auto same_site = create_tab("https://b.site.example/"sv);
    EXPECT(!renderer.can_share_with(same_site, TabProcesses::PerOrigin));
    EXPECT(renderer.can_share_with(same_site, TabProcesses::PerSite));
    EXPECT(!renderer.can_share_with(create_tab("https://other.example/"sv), TabProcesses::PerSite));
    EXPECT(!renderer.can_share_with(create_tab("https://a.site.example/"sv, IsOriginKeyed::Yes), TabProcesses::PerSite));
}

TEST_CASE(tabs_of_several_origins_of_a_site_share_only_by_site)
{
    Renderer renderer;
    auto first = create_tab("https://a.site.example/"sv);
    renderer.host(first);
    EXPECT(renderer.can_share_with(first, TabProcesses::PerOrigin));
    renderer.host(create_tab("https://b.site.example/"sv));

    EXPECT(!renderer.can_share_with(first, TabProcesses::PerOrigin));
    EXPECT(renderer.can_share_with(first, TabProcesses::PerSite));
}

TEST_CASE(cross_origin_isolation_follows_the_documents_agent_even_with_an_inherited_owner)
{
    auto url = "https://a.example/"sv;
    auto ordinary = create_tab(url, IsOriginKeyed::Yes);
    auto context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    context->group()->set_cross_origin_isolation_mode(Web::HTML::CrossOriginIsolationMode::Concrete);
    auto isolated = create_document_in(context, url, ordinary->origin());
    isolated->determine_isolation_key({});
    VERIFY(isolated->isolation_key().has_value());
    EXPECT(isolated->isolation_key()->owner == ordinary->isolation_key()->owner);
    EXPECT(!IsolationKey::allows_hosting(ordinary->isolation_key(), isolated));
    EXPECT(!IsolationKey::allows_hosting(isolated->isolation_key(), ordinary));

    auto child = create_document_in(context, "data:text/html,child"sv, URL::Origin::create_an_opaque_origin(ordinary->origin()));
    child->determine_isolation_key(ordinary->as_creator());
    EXPECT(child->isolation_key() == isolated->isolation_key());

    auto other = create_opaque_tab("data:text/html,other"sv, isolated->origin());
    other->determine_isolation_key(isolated->as_creator());
    EXPECT(other->isolation_key() == ordinary->isolation_key());
}

TEST_CASE(an_origin_keyed_tab_shares_only_with_origin_keyed_tabs_of_its_origin)
{
    auto first = create_tab("https://a.site.example/"sv, IsOriginKeyed::Yes);
    EXPECT(IsolationKey::allows_hosting(first->isolation_key(), create_tab("https://a.site.example/"sv, IsOriginKeyed::Yes)));
    EXPECT(!IsolationKey::allows_hosting(first->isolation_key(), create_tab("https://a.site.example/"sv)));
    EXPECT(!IsolationKey::allows_hosting(first->isolation_key(), create_tab("https://b.site.example/"sv, IsOriginKeyed::Yes)));
}

TEST_CASE(a_process_that_first_hosts_an_iframe_stays_out_of_tab_sharing)
{
    Renderer renderer;
    auto url = "https://a.example/"sv;
    auto tab = create_tab(url);
    auto iframe = create_iframe(url, tab->origin());
    iframe->determine_isolation_key({});
    renderer.host(iframe);
    EXPECT(!renderer.client->can_reuse_for_first_document_of_tab(tab));

    renderer.host(tab);
    EXPECT(!renderer.can_share_with(tab, TabProcesses::PerSite));
}

TEST_CASE(only_iframes_with_nothing_of_another_site_keep_tabs_sharing)
{
    auto tab = create_tab("https://a.site.example/"sv);
    auto shares_after_hosting = [&](Document const& iframe) {
        Renderer renderer;
        renderer.host(tab);
        iframe->determine_isolation_key(tab->as_creator());
        renderer.host(iframe);
        return renderer.can_share_with(tab, TabProcesses::PerOrigin);
    };

    EXPECT(shares_after_hosting(create_iframe("https://b.site.example/"sv, parse_url("https://b.site.example/"sv).origin())));
    EXPECT(shares_after_hosting(create_iframe("data:text/html,frame"sv, URL::Origin::create_an_opaque_origin(tab->origin()))));
    auto other_site = create_iframe("https://other.example/"sv, parse_url("https://other.example/"sv).origin());
    other_site->determine_isolation_key({});
    EXPECT(!IsolationKey::allows_hosting(tab->isolation_key(), other_site));
    EXPECT(!shares_after_hosting(create_iframe("https://a.site.example/sandboxed"sv, URL::Origin::create_an_opaque_origin(tab->origin()))));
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
    navigable.populate_document(original, file);
    EXPECT(original->held_local_file_content);
    EXPECT(original->held_extension_uuid == extension->extension_uuid());

    Web::HTML::HistoryEntryUpdates updates {};
    updates.replacement_document_state = original->descriptor();
    updates.replacement_document_state->id = { 1, 4 };
    entry->url = extension->creation_url();
    updates.url = file->creation_url();
    navigable.apply_history_entry_updates(*entry, updates);
    EXPECT(entry->document_state->populated_document == file);
    EXPECT(entry->document_state->held_local_file_content);
    EXPECT(!entry->document_state->held_extension_uuid.has_value());
}

TEST_CASE(local_file_access_follows_the_process_key)
{
    auto file = URL::Origin::create_an_opaque_origin({}, URL::Origin::OpaqueData::Type::File);
    auto origin = parse_url("https://a.example/"sv).origin();
    EXPECT(IsolationKey { IsolationKey::LocalFiles {} }.may_read_local_files());
    EXPECT(IsolationKey { IsolationKey::SandboxedOrigin { file } }.may_read_local_files());
    EXPECT(!IsolationKey { IsolationKey::SandboxedOrigin { origin } }.may_read_local_files());
    EXPECT(!IsolationKey { origin }.may_read_local_files());
}

TEST_CASE(image_decoder_sharing_follows_the_process_key)
{
    auto origin = parse_url("https://a.site.example/"sv).origin();
    auto site = key_of_site("https://a.site.example/"sv);
    EXPECT(site.site_for_image_decoder() == "https://site.example"_utf16);
    EXPECT(IsolationKey { origin }.site_for_image_decoder() == site.site_for_image_decoder());

    auto data = create_opaque_tab("data:text/html,page"sv, origin);
    data->determine_isolation_key(DocumentCreator { origin, site });
    auto pdf = create_opaque_tab("https://a.site.example/doc.pdf"sv, origin);
    pdf->determine_isolation_key({});
    EXPECT(data->isolation_key()->site_for_image_decoder() == site.site_for_image_decoder());
    EXPECT(pdf->isolation_key()->site_for_image_decoder() == site.site_for_image_decoder());

    EXPECT(IsolationKey { IsolationKey::LocalFiles {} }.site_for_image_decoder() == "file://"_utf16);
    EXPECT(!IsolationKey { URL::Origin::create_opaque() }.site_for_image_decoder().has_value());
    EXPECT(!IsolationKey { IsolationKey::SandboxedOrigin { origin } }.site_for_image_decoder().has_value());
    EXPECT(!IsolationKey { IsolationKey::WebUI { "settings"_string } }.site_for_image_decoder().has_value());
    EXPECT(!IsolationKey { IsolationKey::Extension { "extension"_string } }.site_for_image_decoder().has_value());
}

TEST_CASE(a_document_of_a_tuple_origin_has_the_key_of_its_site_or_origin)
{
    auto url = "https://a.site.example/"sv;
    EXPECT(IsolationKey::for_document(create_tab(url), {}) == key_of_site("https://b.site.example/"sv));
    EXPECT(IsolationKey::for_document(create_tab(url, IsOriginKeyed::Yes), {}) == IsolationKey { parse_url(url).origin() });
}

TEST_CASE(only_an_empty_document_of_no_known_origin_has_no_key)
{
    auto site = parse_url("https://a.example/"sv).origin();
    EXPECT(!IsolationKey::for_document(create_opaque_tab("about:blank"sv, {}), {}).has_value());
    EXPECT(!IsolationKey::for_document(create_opaque_tab("about:error"sv, {}), {}).has_value());
    EXPECT(IsolationKey::for_document(create_opaque_tab("about:blank"sv, site), {}) == key_of_site("https://a.example/"sv));

    auto unknown = create_opaque_tab("data:text/html,page"sv, {});
    EXPECT(IsolationKey::for_document(unknown, {}) == IsolationKey { unknown->origin() });
}

TEST_CASE(an_initial_blank_document_takes_the_creators_key_only_when_it_inherits_its_origin)
{
    auto origin = parse_url("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv).origin();
    auto creator = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}, origin).document;
    creator->determine_isolation_key({});
    VERIFY(creator->isolation_key().has_value());
    auto group = creator->browsing_context().group();
    auto blank = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(creator.ptr(), {}, *group, {}, {}).document;
    EXPECT(blank->isolation_key() == creator->isolation_key());

    auto sandboxed = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(creator.ptr(), {}, *group, {}, {}, {}, {}, Web::HTML::SandboxingFlagSet::SandboxedOrigin).document;
    EXPECT(!sandboxed->isolation_key().has_value());
    EXPECT(IsolationKey::allows_hosting(creator->isolation_key(), sandboxed));
}

TEST_CASE(a_replacement_blank_document_inherits_the_key_of_the_opaque_origin_it_shares)
{
    auto url = "moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv;
    auto creator = create_opaque_tab(url, parse_url(url).origin(), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    creator->determine_isolation_key({});
    auto replacement = create_document_in(creator->browsing_context(), "about:blank"sv, creator->origin());
    EXPECT(IsolationKey::for_document(replacement, creator->as_creator()) == creator->isolation_key());
}

TEST_CASE(a_local_file_blob_takes_the_local_files_key_unless_sandboxed)
{
    auto origin = URL::Origin::create_an_opaque_origin({}, URL::Origin::OpaqueData::Type::File);
    DocumentCreator creator { origin, IsolationKey { IsolationKey::LocalFiles {} } };
    auto context = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).browsing_context;
    auto blob = create_document_in(context, "blob:null/abc"sv, origin);
    EXPECT(IsolationKey::for_document(blob, creator) == creator.isolation_key);

    auto viewer = create_opaque_tab("blob:null/abc"sv, origin);
    EXPECT(IsolationKey::for_document(viewer, creator) == creator.isolation_key);

    auto sandboxed = create_opaque_tab("blob:null/abc"sv, origin, Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    auto key = IsolationKey::for_document(sandboxed, creator);
    VERIFY(key.has_value());
    EXPECT(key->owner.has<IsolationKey::SandboxedOrigin>());
    EXPECT(!key->may_read_local_files());
}

TEST_CASE(a_document_inherits_its_creators_key)
{
    auto creator_origin = parse_url("https://a.example/"sv).origin();
    auto document = create_opaque_tab("data:text/html,page"sv, creator_origin);

    IsolationKey sandboxed { IsolationKey::SandboxedOrigin { creator_origin } };
    EXPECT(IsolationKey::for_document(document, DocumentCreator { creator_origin, sandboxed }) == sandboxed);
    EXPECT(IsolationKey::for_document(document, DocumentCreator { creator_origin }) == key_of_site("https://a.example/"sv));
}

TEST_CASE(a_document_whose_opaque_creator_has_no_key_gets_its_own)
{
    auto creator_origin = URL::Origin::create_an_opaque_origin(parse_url("https://a.example/"sv).origin());
    auto document = create_opaque_tab("data:text/html,page"sv, creator_origin);

    EXPECT(IsolationKey::for_document(document, DocumentCreator { creator_origin }) == IsolationKey { document->origin() });
}

TEST_CASE(a_sandboxed_document_shares_no_key_with_its_origin)
{
    auto origin = parse_url("https://a.site.example/"sv).origin();
    auto document = create_opaque_tab("https://a.site.example/"sv, origin, Web::HTML::SandboxingFlagSet::SandboxedOrigin);

    EXPECT(IsolationKey::for_document(document, DocumentCreator { origin, key_of_site("https://a.site.example/"sv) }) == IsolationKey { IsolationKey::SandboxedOrigin { origin } });
}

TEST_CASE(documents_with_access_a_site_must_not_get_have_keys_of_their_own)
{
    auto file = create_opaque_tab("file:///page.html"sv, {});
    EXPECT(IsolationKey::for_document(file, {}) == IsolationKey { IsolationKey::LocalFiles {} });

    EXPECT(IsolationKey::for_document(create_opaque_tab("about:settings"sv, {}), {}) == IsolationKey { IsolationKey::WebUI { "settings"_string } });

    auto uuid = "c0ffee00-0000-4000-8000-000000000001"sv;
    auto extension_page = create_tab("moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv, IsOriginKeyed::Yes);
    EXPECT(IsolationKey::for_document(extension_page, {}) == IsolationKey { IsolationKey::Extension { MUST(String::from_utf8(uuid)) } });
}

TEST_CASE(a_document_never_has_the_key_of_a_web_ui_or_extension_that_made_it)
{
    auto extension_origin = parse_url("moz-extension://c0ffee00-0000-4000-8000-000000000001/"sv).origin();
    auto document = create_opaque_tab("data:text/html,page"sv, extension_origin);

    IsolationKey web_ui { IsolationKey::WebUI { "settings"_string } };
    IsolationKey extension { IsolationKey::Extension { extension_origin.host().serialize() } };
    IsolationKey sandboxed { IsolationKey::SandboxedOrigin { extension_origin } };
    for (auto const& key : { web_ui, extension, sandboxed })
        EXPECT(IsolationKey::for_document(document, DocumentCreator { extension_origin, key }) != key);

    IsolationKey local_files { IsolationKey::LocalFiles {} };
    EXPECT(IsolationKey::for_document(document, DocumentCreator { parse_url("file:///page.html"sv).origin(), local_files }) == local_files);
}

TEST_CASE(a_process_hosts_only_documents_of_its_key)
{
    auto document = create_tab("https://a.example/"sv);

    EXPECT(IsolationKey::allows_hosting({}, document));
    EXPECT(IsolationKey::allows_hosting(key_of_site("https://a.example/"sv), document));
    EXPECT(!IsolationKey::allows_hosting(key_of_site("https://b.example/"sv), document));
    EXPECT(!IsolationKey::allows_hosting(IsolationKey { IsolationKey::LocalFiles {} }, document));
}

TEST_CASE(a_privileged_document_joins_only_a_process_of_its_key)
{
    auto extension_page = "moz-extension://c0ffee00-0000-4000-8000-000000000001/page.html"sv;
    auto local_file = create_opaque_tab("file:///page.html"sv, {});
    Document const documents[] {
        local_file,
        create_opaque_tab("about:settings"sv, {}),
        create_tab(extension_page, IsOriginKeyed::Yes),
        create_opaque_tab(extension_page, parse_url(extension_page).origin(), Web::HTML::SandboxingFlagSet::SandboxedOrigin),
    };
    for (auto const& document : documents) {
        document->determine_isolation_key({});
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
