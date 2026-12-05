/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <LibDatabase/Database.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>

using WebView::ServiceWorkerStore;
using namespace Web::ServiceWorker;

static URL::URL url(StringView string)
{
    return URL::Parser::basic_parse(string).release_value();
}

static void store_registration(ServiceWorkerStore& store, u64 id, StringView scope, UnixDateTime last_write)
{
    Vector<ServiceWorkerScriptResource> script_resources;
    script_resources.append({
        .url = url("https://example.com/worker.js"sv),
        .status = 200,
        .header_list = { { "Content-Type"sv, "text/javascript"sv } },
        .body = MUST(ByteBuffer::copy("// A worker."sv.bytes())),
    });
    ServiceWorkerStore::Registration registration {
        .id = id,
        .storage_key_origin = url("https://example.com"sv).origin(),
        .top_level_site = "https://example.com"_utf16,
        .has_cross_site_ancestor = false,
        .scope_url = url(scope),
        .update_via_cache = ServiceWorkerUpdateViaCache::Imports,
        .navigation_preload_enabled = false,
        .navigation_preload_header_value = "true"sv,
        .last_write = last_write,
        .waiting_worker = {},
        .active_worker = ServiceWorkerStore::Worker {
            .id = id,
            .script_url = url("https://example.com/worker.js"sv),
            .type = Web::HTML::WorkerType::Classic,
            .state = ServiceWorkerState::Activated,
            .set_of_event_types_to_handle = {},
            .top_level_origin = url("https://example.com"sv).origin(),
        },
    };
    Array new_script_resources { ServiceWorkerStore::NewScriptResources { .worker_id = id, .script_resources = script_resources } };
    MUST(store.put_registration(registration, new_script_resources));
}

static Vector<String> stored_scopes(ServiceWorkerStore& store)
{
    Vector<String> scopes;
    for (auto const& registration : MUST(store.load_registrations()).registrations)
        scopes.append(registration.scope_url.serialize());
    return scopes;
}

TEST_CASE(clearing_site_data_clears_the_registrations_that_changed_since_a_time)
{
    Test::HeadlessTestEnvironment environment { "TestServiceWorkerRegistryStore"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto database = TRY_OR_FAIL(Database::Database::create_memory_backed());
    EXPECT_EQ(TRY_OR_FAIL(ServiceWorkerStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
    auto owned_store = TRY_OR_FAIL(ServiceWorkerStore::create(*database));
    auto& store = *owned_store;
    store_registration(store, 1, "https://example.com/old/"sv, UnixDateTime::from_milliseconds_since_epoch(1000));
    store_registration(store, 2, "https://example.com/new/"sv, UnixDateTime::from_milliseconds_since_epoch(5000));
    store_registration(store, 3, "https://example.com/newest/"sv, UnixDateTime::from_milliseconds_since_epoch(9000));

    auto& session = WebView::Application::default_session();
    session.service_worker_store = move(owned_store);
    session.service_worker_registry->load_stored_registrations();
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);

    session.service_worker_registry->clear_site_data_since(UnixDateTime::from_milliseconds_since_epoch(5000));
    EXPECT_EQ(stored_scopes(store), Vector { "https://example.com/old/"_string });
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(1)).size(), 1u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(2)).size(), 0u);
    EXPECT_EQ(TRY_OR_FAIL(store.load_script_resources(3)).size(), 0u);

    // A registration that is no longer in memory is not written again.
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(stored_scopes(store), Vector { "https://example.com/old/"_string });

    session.service_worker_registry->clear_site_data_since(UnixDateTime::from_milliseconds_since_epoch(0));
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(stored_scopes(store).is_empty());
}
