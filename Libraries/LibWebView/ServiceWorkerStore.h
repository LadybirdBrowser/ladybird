/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibDatabase/Database.h>
#include <LibRequests/CacheSizes.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/WorkerTypes.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <LibWebView/Export.h>
#include <LibWebView/ServiceWorkerStoredFiles.h>

namespace WebView {

// The service worker registrations of a browsing session that outlive the browser, each with its waiting worker, its
// active worker and their script resource maps. The session's ServiceWorkerRegistry decides what is stored, and when.
class WEBVIEW_API ServiceWorkerStore {
    AK_MAKE_NONCOPYABLE(ServiceWorkerStore);
    AK_MAKE_NONMOVABLE(ServiceWorkerStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The schema has the tables of this store and those of ServiceWorkerCacheStore.
    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    // The bodies of the workers' scripts are files in the directory, or are kept in memory without one.
    static ErrorOr<NonnullOwnPtr<ServiceWorkerStore>> create(Database::Database&, Optional<ByteString> directory = {});

    // https://w3c.github.io/ServiceWorker/#dfn-service-worker
    struct Worker {
        Web::ServiceWorker::ServiceWorkerId id { 0 };
        URL::URL script_url;
        Web::HTML::WorkerType type { Web::HTML::WorkerType::Classic };
        Web::ServiceWorker::ServiceWorkerState state { Web::ServiceWorker::ServiceWorkerState::Installed };
        Vector<String> set_of_event_types_to_handle;
        Optional<URL::Origin> top_level_origin;

        bool operator==(Worker const&) const = default;
    };

    // https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration
    struct Registration {
        Web::ServiceWorker::ServiceWorkerRegistrationId id { 0 };
        URL::Origin storage_key_origin;
        Optional<Utf16String> top_level_site;
        bool has_cross_site_ancestor { false };
        URL::URL scope_url;
        Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache { Web::ServiceWorker::ServiceWorkerUpdateViaCache::Imports };
        // https://w3c.github.io/ServiceWorker/#service-worker-registration-navigation-preload-enabled-flag
        bool navigation_preload_enabled { false };
        // https://w3c.github.io/ServiceWorker/#service-worker-registration-navigation-preload-header-value
        ByteString navigation_preload_header_value { "true"sv };
        // https://w3c.github.io/ServiceWorker/#dfn-last-update-check-time
        Optional<UnixDateTime> last_update_check_time;
        UnixDateTime last_write;
        Optional<Worker> waiting_worker;
        Optional<Worker> active_worker;

        bool operator==(Registration const&) const = default;
    };

    struct StoredRegistrations {
        Vector<Registration> registrations;
        Web::ServiceWorker::ServiceWorkerRegistrationId greatest_registration_id { 0 };
        Web::ServiceWorker::ServiceWorkerId greatest_service_worker_id { 0 };
    };

    // A registration whose rows do not describe one is left out.
    ErrorOr<StoredRegistrations> load_registrations();

    ErrorOr<Vector<Web::ServiceWorker::ServiceWorkerScriptResource>> load_script_resources(Web::ServiceWorker::ServiceWorkerId);

    ErrorOr<u64> size_of_script_resources(Web::ServiceWorker::ServiceWorkerId);

    struct NewScriptResources {
        Web::ServiceWorker::ServiceWorkerId worker_id { 0 };
        ReadonlySpan<Web::ServiceWorker::ServiceWorkerScriptResource> script_resources;
    };

    // A worker that is no longer the registration's waiting worker or active worker is removed with its script
    // resource map.
    ErrorOr<void> put_registration(Registration const&, ReadonlySpan<NewScriptResources> = {});

    struct RegistrationToRemove {
        Web::ServiceWorker::ServiceWorkerRegistrationId id;
        String storage_key;
        UnixDateTime last_write;
    };
    ErrorOr<void> delete_registrations(ReadonlySpan<RegistrationToRemove>);
    ErrorOr<void> remove_pending_files(UnixDateTime since, Function<bool(URL::Origin const&)> const& matches = {});
    Requests::CacheSizes estimate_size_written_since(UnixDateTime) const;
    // The storage keys from the first up to the end, but not the end, that have a registration or a cache kept.
    Vector<String> storage_keys_in_range(String const& first, String const& end) const;

private:
    struct Statements {
        PendingFileRemovals pending_file_removals;
        Database::StatementID select_registrations { 0 };
        Database::StatementID select_workers { 0 };
        Database::StatementID select_greatest_registration_id { 0 };
        Database::StatementID select_greatest_worker_id { 0 };
        Database::StatementID select_script_resources { 0 };
        Database::StatementID select_size_of_script_resources { 0 };
        Database::StatementID select_script_files { 0 };
        Database::StatementID select_script_files_of_worker { 0 };
        Database::StatementID select_script_files_of_other_workers { 0 };
        Database::StatementID select_script_files_of_registration { 0 };
        Database::StatementID put_registration { 0 };
        Database::StatementID put_worker { 0 };
        Database::StatementID put_script_resource { 0 };
        Database::StatementID delete_script_resources_of_worker { 0 };
        Database::StatementID delete_script_resources_of_other_workers { 0 };
        Database::StatementID delete_other_workers { 0 };
        Database::StatementID delete_script_resources_of_registration { 0 };
        Database::StatementID delete_workers_of_registration { 0 };
        Database::StatementID delete_registration { 0 };
        Database::StatementID estimate_size_written_since { 0 };
        Database::StatementID select_storage_keys_in_range { 0 };
    };

    ServiceWorkerStore(NonnullRefPtr<Database::Database>, Statements, NonnullOwnPtr<ServiceWorkerStoredFiles> script_files);

    ErrorOr<void> remove_script_files_that_no_row_names();

    NonnullRefPtr<Database::Database> m_database;
    Statements m_statements;

    NonnullOwnPtr<ServiceWorkerStoredFiles> m_script_files;
    ServiceWorkerStoredFiles::FileId m_greatest_script_file_id { 0 };
};

}
