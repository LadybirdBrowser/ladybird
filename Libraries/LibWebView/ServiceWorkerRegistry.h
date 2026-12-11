/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/ServiceWorker/FetchEventChannel.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/HTML/WorkerAgentForward.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/ServiceWorkerCacheStorage.h>
#include <LibWebView/ServiceWorkerNavigationPreload.h>
#include <LibWebView/ServiceWorkerScriptFetch.h>

namespace WebView {

class WEBVIEW_API ServiceWorkerClientConnection {
public:
    explicit ServiceWorkerClientConnection(WebContentClient&);
    explicit ServiceWorkerClientConnection(WebWorkerClient&);

    void const* identity() const;

    template<typename Callback>
    void visit_open_connection(Callback callback) const
    {
        m_connection.visit([&](auto const& connection) {
            if (connection && connection->is_open())
                callback(*connection);
        });
    }

    void service_worker_job_settled(Web::ServiceWorker::ServiceWorkerRequestId, Web::ServiceWorker::ServiceWorkerJobResult const&) const;
    void service_worker_registration_lookup_finished(Web::ServiceWorker::ServiceWorkerRequestId, Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> const&) const;
    void report_violation_of_environment(Web::HTML::EnvironmentId const&, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective, URL::URL const& resource) const;

private:
    Variant<WeakPtr<WebContentClient>, WeakPtr<WebWorkerClient>> m_connection;
};

struct ServiceWorkerClientEnvironment {
    ServiceWorkerClientConnection connection;
    CanonicalEnvironmentSettingsObject const& settings;
    bool has_cross_site_ancestor { false };
    Optional<Web::HTML::CrossProcessId> navigable_id {};
    Optional<Web::HTML::CrossProcessId> top_level_traversable_id {};
};

class WEBVIEW_API ServiceWorkerRegistry : public Weakable<ServiceWorkerRegistry> {
    AK_MAKE_NONCOPYABLE(ServiceWorkerRegistry);
    AK_MAKE_NONMOVABLE(ServiceWorkerRegistry);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ServiceWorkerRegistry(BrowsingSession&);
    ~ServiceWorkerRegistry();

    static void environment_was_discarded(Web::HTML::EnvironmentId const&);

    using NavigationFetchEventId = u64;
    Optional<NavigationFetchEventId> handle_fetch_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const&, Web::Fetch::Infrastructure::Request const&, Function<void(Web::ServiceWorker::FetchEventResult)> on_complete);

    // The navigation's fetch was stopped before its fetch event settled, so on_complete never runs.
    void cancel_fetch_event_of_navigation(NavigationFetchEventId);

    void cancel_navigation_preload(NavigationFetchEventId);
    Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match_reserved_client_of_worker(ServiceWorkerClientEnvironment const&, URL::URL const& url);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> reserved_client_became_window(Web::HTML::EnvironmentId const& reserved_client_id, Web::HTML::EnvironmentId const& window_id);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker_of_client(Web::HTML::EnvironmentId const&);
    static void environment_became_execution_ready(Web::HTML::EnvironmentId const&);
    static void navigable_did_activate_document(CanonicalNavigable const&, Optional<Utf16String const&> navigation_id);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> client_inherits_active_service_worker(Web::HTML::EnvironmentId const& client_id, Web::HTML::EnvironmentId const& creator_id);
    static void client_has_no_active_service_worker(Web::HTML::EnvironmentId const&);

    void schedule_job(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerJobRequest);
    void get_registration(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerRequestId, URL::URL client_url);
    void get_registrations(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerRequestId);
    void get_ready_registration(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerRequestId, URL::URL creation_url);
    void client_did_dispatch_dom_content_loaded(Web::HTML::EnvironmentId const&);

    bool is_service_worker_agent(Web::HTML::WorkerAgentId) const;
    void service_worker_did_run(Web::HTML::WorkerAgentId, Web::ServiceWorker::RunServiceWorkerResult, Vector<String> event_types_to_handle);
    void service_worker_did_use_script(Web::HTML::WorkerAgentId, URL::URL);
    void service_worker_did_fetch_imported_script_from_network(Web::HTML::WorkerAgentId);
    void service_worker_did_finish_lifecycle_event(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerLifecycleEvent, bool succeeded);
    void service_worker_did_import_script(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerScriptResource);
    void service_worker_did_call_skip_waiting(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerRequestId);
    void service_worker_did_change_pending_events(Web::HTML::WorkerAgentId, bool has_pending_events);
    void service_worker_did_respond_to_heartbeat(Web::HTML::WorkerAgentId, u64 heartbeat_id);
    void terminate_service_worker_for_testing(Web::ServiceWorker::ServiceWorkerId, bool kill_process);

    void navigation_preload(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerRequestId, Web::ServiceWorker::ServiceWorkerRegistrationId, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation, ByteString header_value);
    void service_worker_did_request_claim(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerRequestId);
    void service_worker_did_request_client_navigation(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerRequestId, String const& client_id, URL::URL const&);
    void client_did_navigate_service_worker_client(u64 navigation_id, ServiceWorkerClientConnection const& provider, Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>, Optional<Utf16String> started_navigation_id);
    void connect_fetch_channel(ServiceWorkerClientConnection const& requester, Web::ServiceWorker::ServiceWorkerRequestId, Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId);
    void cache_storage_operation(ServiceWorkerClientEnvironment const&, u64 request_id, Web::ServiceWorker::CacheStorageRequest const&);
    void cache_objects_were_released(Web::HTML::EnvironmentId const& client, ReadonlySpan<Web::ServiceWorker::CacheId>);
    u64 storage_usage(ServiceWorkerClientEnvironment const&);
    void client_did_fetch_subresource(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId);
    void service_worker_did_request_clients(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerRequestId, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType);
    void client_did_provide_service_worker_client_snapshots(u64 query_id, ServiceWorkerClientConnection const& provider, Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>);

    void post_message_to_service_worker(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerClientSnapshot, Web::ServiceWorker::ServiceWorkerId, Web::HTML::SerializedTransferRecord);
    void service_worker_did_post_message_to_service_worker(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerId, Web::HTML::SerializedTransferRecord);
    void service_worker_did_post_message_to_client(Web::HTML::WorkerAgentId, String const& client_id, Web::HTML::SerializedTransferRecord);
    void service_worker_process_did_exit(Web::HTML::WorkerAgentId);

    void load_stored_registrations();
    void load_stored_caches();

    // Clears the registrations that changed at or after the time, as an unregistration that waits for nothing does.
    void clear_site_data_since(UnixDateTime);

    void clear_registrations_for_testing(URL::Origin const& top_level_origin);
    void reload_stored_registrations_for_testing(URL::Origin const& top_level_origin);
    void set_quotas_for_testing(ServiceWorkerCacheStorage::Quotas quotas) { m_cache_storage.set_quotas_for_testing(quotas); }
    u64 usage_for_testing(ServiceWorkerPartition const& partition) const { return m_cache_storage.usage(partition); }

    // The most register and update jobs of one pool that fetch and check their scripts at once.
    static constexpr size_t MAX_RUNNING_UPDATES_PER_POOL = 8;

    // The most bytes of imported scripts that differ from the newest worker's that an update check holds.
    static constexpr u64 MAX_SIZE_OF_CHANGED_IMPORTS = 64 * MiB;
    void set_max_size_of_changed_imports_for_testing(u64 size) { m_max_size_of_changed_imports = size; }

private:
    using Partition = ServiceWorkerPartition;

    struct RegistrationKey {
        Partition partition;
        String serialized_scope_url;

        bool operator==(RegistrationKey const&) const = default;
    };

    struct RegistrationKeyTraits : public DefaultTraits<RegistrationKey> {
        static unsigned hash(RegistrationKey const&);
    };

    struct JobInProgress {
        u64 job_id { 0 };
        RegistrationKey job_queue_key;
        Optional<Web::ServiceWorker::ServiceWorkerId> newest_worker;
    };

    enum class AwaitedStep : u8 {
        None,
        Start,
        Restart,
        InstallEvent,
        ActivateEvent,
    };

    struct MessageWaitingForRun {
        Web::ServiceWorker::ServiceWorkerMessageSource source;
        URL::Origin origin;
        Web::HTML::SerializedTransferRecord message;
    };

    // https://w3c.github.io/ServiceWorker/#dfn-service-worker
    struct ServiceWorkerRecord {
        AK_ALLOC_WITH_KMALLOC;

        Web::ServiceWorker::ServiceWorkerId id { 0 };
        Web::ServiceWorker::ServiceWorkerRegistrationId registration_id { 0 };
        Partition partition;
        URL::URL script_url;
        Web::HTML::WorkerType type { Web::HTML::WorkerType::Classic };
        Web::ServiceWorker::ServiceWorkerState state { Web::ServiceWorker::ServiceWorkerState::Parsed };
        Vector<String> set_of_event_types_to_handle;
        bool skip_waiting_flag { false };
        bool has_pending_events { false };

        Optional<Web::HTML::WorkerAgentId> agent_id;
        RefPtr<WebWorkerClient> process;
        AwaitedStep awaited_step { AwaitedStep::None };
        Optional<JobInProgress> job_in_progress;
        RefPtr<Core::Timer> deadline_timer;
        Optional<URL::Origin> top_level_origin;

        // https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
        Vector<Web::ServiceWorker::ServiceWorkerScriptResource> script_resources;
        bool script_resources_are_stored { false };

        // What the scripts of the worker's script resource map count against the quotas of its partition.
        u64 charged_size_of_scripts { 0 };

        // Whether the Hub refused a script of the worker, for its size or for the quotas.
        bool refused_a_script { false };

        // https://w3c.github.io/ServiceWorker/#dfn-set-of-used-scripts
        Vector<URL::URL> set_of_used_scripts;

        // https://w3c.github.io/ServiceWorker/#dfn-force-bypass-cache-for-import-scripts-flag
        bool force_bypass_cache_for_import_scripts { false };
        Vector<MessageWaitingForRun> messages_waiting_for_run;
        bool activate_event_waits_for_run { false };

        RefPtr<Core::Timer> heartbeat_timer;
        Optional<u64> unanswered_heartbeat;
        RefPtr<Web::ServiceWorker::FetchEventChannel> fetch_channel_of_hub;
    };

    struct NavigationFetchEvent {
        Web::ServiceWorker::ServiceWorkerId service_worker { 0 };
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
        Web::HTML::EnvironmentId reserved_client;
        Function<void(Web::ServiceWorker::FetchEventResult)> on_complete;
    };
    void service_worker_stopped_before_navigation_fetch_event_settled(NavigationFetchEventId);

    // https://w3c.github.io/ServiceWorker/#dfn-service-worker-client
    struct ControlledClient {
        Web::HTML::EnvironmentId id;
        Web::ServiceWorker::ServiceWorkerId active_service_worker { 0 };
    };

    struct PartitionTermination {
        Partition partition;
        NonnullRefPtr<Core::Timer> timer;
    };

    // https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration
    struct Registration {
        AK_ALLOC_WITH_KMALLOC;

        Web::ServiceWorker::ServiceWorkerRegistrationId id { 0 };
        RegistrationKey key;
        URL::URL scope_url;
        Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache { Web::ServiceWorker::ServiceWorkerUpdateViaCache::Imports };
        Optional<Web::ServiceWorker::ServiceWorkerId> installing_worker;
        Optional<Web::ServiceWorker::ServiceWorkerId> waiting_worker;
        Optional<Web::ServiceWorker::ServiceWorkerId> active_worker;

        // https://w3c.github.io/ServiceWorker/#service-worker-registration-navigation-preload-enabled-flag
        bool navigation_preload_enabled { false };

        // https://w3c.github.io/ServiceWorker/#service-worker-registration-navigation-preload-header-value
        ByteString navigation_preload_header_value { "true"sv };

        // https://w3c.github.io/ServiceWorker/#dfn-last-update-check-time
        Optional<UnixDateTime> last_update_check_time;

        UnixDateTime last_write;
        bool is_stored { false };
    };

    struct MatchedClient {
        Web::HTML::EnvironmentId id;
        Web::Bindings::ClientType type { Web::Bindings::ClientType::Window };
        u64 creation_order { 0 };
        u64 last_focus_order { 0 };
        Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot> snapshot;
    };

    struct ClientsRequest {
        u64 id { 0 };
        Web::ServiceWorker::ServiceWorkerId worker_id { 0 };
        Web::ServiceWorker::ServiceWorkerRequestId request_id { 0 };
        bool is_get { false };
        bool is_client_navigation { false };
        Vector<MatchedClient> clients;
        RefPtr<Core::Timer> timeout;
    };

    struct WaitingClientsGet {
        Web::HTML::WorkerAgentId agent_id { 0 };
        Web::ServiceWorker::ServiceWorkerRequestId request_id { 0 };
        String client_id;
        bool is_client_navigation { false };
    };

    // The clients that one process was asked to describe for a ClientsRequest.
    struct ClientsQuery {
        u64 id { 0 };
        u64 request_id { 0 };
        void const* process { nullptr };
        Vector<Web::HTML::EnvironmentId> clients;
    };

    struct JobClient {
        ServiceWorkerClientConnection connection;
        Web::HTML::EnvironmentId environment_id;
        Web::ServiceWorker::ServiceWorkerRequestId request_id { 0 };
        Web::HTML::SerializedEnvironmentSettingsObject settings;
        Optional<Web::HTML::CrossProcessId> navigable_id;
        Optional<Web::HTML::CrossProcessId> top_level_traversable_id;
        bool has_dispatched_dom_content_loaded { false };
    };

    // https://w3c.github.io/ServiceWorker/#dfn-job
    struct Job {
        AK_ALLOC_WITH_KMALLOC;

        u64 id { 0 };
        Web::ServiceWorker::ServiceWorkerJobType job_type { Web::ServiceWorker::ServiceWorkerJobType::Register };
        Partition partition;
        URL::URL scope_url;
        Optional<URL::URL> script_url;
        Web::HTML::WorkerType worker_type { Web::HTML::WorkerType::Classic };
        Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache { Web::ServiceWorker::ServiceWorkerUpdateViaCache::Imports };
        Optional<JobClient> client;
        URL::Origin referrer_origin;
        bool force_bypass_cache { false };
        Vector<NonnullOwnPtr<Job>> list_of_equivalent_jobs;
        bool job_promise_has_settled { false };
        bool has_started { false };

        bool is_equivalent_to(Job const&) const;
    };

    using JobQueue = Vector<NonnullOwnPtr<Job>>;

    struct OngoingUpdate {
        u64 job_id { 0 };
        RegistrationKey job_queue_key;
        Optional<Web::ServiceWorker::ServiceWorkerId> newest_worker;
        NonnullRefPtr<ServiceWorkerScriptFetch> script_fetch;
        Vector<Web::ServiceWorker::ServiceWorkerScriptResource> updated_resource_map;
        bool has_updated_resources { false };
        Vector<Web::ServiceWorker::ServiceWorkerScriptResource> imported_scripts_to_check;
        u64 size_of_changed_imports { 0 };
    };

    struct ReadyRequest {
        ServiceWorkerClientConnection connection;
        Web::HTML::EnvironmentId environment_id;
        Web::ServiceWorker::ServiceWorkerRequestId request_id { 0 };
        Partition partition;
        URL::URL creation_url;
    };

    Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match_reserved_client(Optional<Partition> const&, Web::HTML::EnvironmentId const& reserved_client, URL::URL const& url);
    static Optional<Partition> partition_of_reserved_client_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const&);
    RefPtr<Web::ServiceWorker::FetchEventChannel> fetch_channel_of_hub(ServiceWorkerRecord&);
    bool is_using(ControlledClient const&, Registration const&) const;
    bool any_service_worker_client_is_using(Registration const&) const;
    void handle_service_worker_client_unload(Web::HTML::EnvironmentId const&);
    void finish_clients_gets_waiting_for(Web::HTML::EnvironmentId const&);
    void notify_controller_change(Web::HTML::EnvironmentId const&, Web::ServiceWorker::ServiceWorkerDescriptor const&);

    struct HostedClient {
        ServiceWorkerClientConnection connection;
        CanonicalEnvironmentSettingsObject const& settings;
        bool has_cross_site_ancestor { false };
        bool is_window { false };
        Optional<Web::HTML::AgentType> agent_type;
        Optional<Web::HTML::EnvironmentId> outside_settings_id;
    };
    void for_each_hosted_client(Function<IterationDecision(HostedClient const&)> const&) const;
    bool is_active_service_worker_of_hosted_client(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId) const;
    Optional<ServiceWorkerClientConnection> connection_of_client(Web::HTML::EnvironmentId const&) const;

    void schedule_job(NonnullOwnPtr<Job>);
    ServiceWorkerScriptFetch::Job script_fetch_job_of(Job const&, Registration const&) const;
    ServiceWorkerScriptFetch::Client script_fetch_client_of(Job const&, Registration const&) const;
    bool abandon_update_if_registration_was_removed(RegistrationKey const& job_queue_key, Job&);
    void check_the_next_imported_script(u64 job_id);
    void did_fetch_imported_script_to_check(u64 job_id, ServiceWorkerScriptFetch::Result);
    void finish_update(OngoingUpdate);
    void set_last_update_check_time(Registration&);
    bool is_stale(Registration const&) const;
    void soft_update(Registration&, bool force_bypass_cache = false);
    void schedule_soft_update(Registration&);
    void run_job(RegistrationKey const& job_queue_key);
    void finish_job(RegistrationKey const& job_queue_key, Job&);
    Job* job_in_progress_of(ServiceWorkerRecord const&);
    void resolve_job_promise(Job&, Web::ServiceWorker::ServiceWorkerJobResult const&);
    void reject_job_promise(Job&, Web::ServiceWorker::ServiceWorkerJobError);
    void settle_job_promise(Job&, Web::ServiceWorker::ServiceWorkerJobResult const&);

    void register_(RegistrationKey const& job_queue_key, Job&);
    void update(RegistrationKey const& job_queue_key, Job&);
    void continue_update(u64 job_id, ServiceWorkerScriptFetch::Result);
    void fail_update(ServiceWorkerRecord&, Web::ServiceWorker::ServiceWorkerJobError);
    void record_script(ServiceWorkerRecord&, Web::ServiceWorker::ServiceWorkerScriptResource);
    void set_charged_size_of_scripts(ServiceWorkerRecord&, u64 charged_size);
    bool run_service_worker(ServiceWorkerRecord&);
    void install(ServiceWorkerRecord&);
    void finish_install(ServiceWorkerRecord&, bool install_failed);
    void activate(Registration&);
    void dispatch_activate_event(ServiceWorkerRecord&);
    void finish_activate(ServiceWorkerRecord&);
    void try_activate(Registration&);
    void unregister(RegistrationKey const& job_queue_key, Job&);
    void try_clear_registration(Registration&);
    void clear_registration(Registration&);
    void update_registration_state(Registration&, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerId> source);
    void update_worker_state(ServiceWorkerRecord&, Web::ServiceWorker::ServiceWorkerState);

    void dispatch_lifecycle_event(ServiceWorkerRecord&, Web::ServiceWorker::ServiceWorkerLifecycleEvent);
    void dispatch_message_event(Partition const& sender_partition, Web::ServiceWorker::ServiceWorkerId, Web::ServiceWorker::ServiceWorkerMessageSource, URL::Origin const&, Web::HTML::SerializedTransferRecord);
    void start_heartbeat(ServiceWorkerRecord&);
    void send_heartbeat(ServiceWorkerRecord&);
    bool has_client_in_partition(Partition const&) const;
    void stop_workers_of_partitions_without_clients();
    void stop_idle_workers_of_partition(Partition const&);
    bool service_worker_has_no_pending_events(Optional<Web::ServiceWorker::ServiceWorkerId>) const;
    void pending_events_of_service_worker_ended(Web::ServiceWorker::ServiceWorkerRegistrationId);
    bool is_unregistered(Registration const&) const;
    void terminate_service_worker(ServiceWorkerRecord&);
    void service_worker_stopped(ServiceWorkerRecord&);
    void forget_service_worker_if_unused(Web::ServiceWorker::ServiceWorkerId);
    ServiceWorkerRecord* service_worker_of_agent(Web::HTML::WorkerAgentId);
    void discard_service_worker(Web::ServiceWorker::ServiceWorkerId);

    enum class KeepWorkersRunnable : u8 {
        No,
        Yes,
    };

    void load_stored_registrations(Function<bool(Partition const&)> const& is_wanted);
    void continue_activation_of_loaded_registrations(Vector<Web::ServiceWorker::ServiceWorkerRegistrationId> const&);
    void schedule_storing(Registration&);
    void store_changed_registrations();
    void store_registration(Registration&);
    void forget_stored_registration(Registration&, KeepWorkersRunnable);
    Optional<Vector<Web::ServiceWorker::ServiceWorkerScriptResource>> script_resource_map_of(ServiceWorkerRecord const&) const;
    void clear_registrations_matching(Function<bool(Registration const&)> const&);
    void finish_clients_request_if_described(u64 clients_request_id);
    void finish_clients_request(u64 clients_request_id);
    void for_each_process_in_partition(Partition const&, Function<void(ServiceWorkerClientConnection const&)> const&) const;

    Registration& set_registration(Job const&);
    void set_update_via_cache_mode(Registration&, Web::ServiceWorker::ServiceWorkerUpdateViaCache);
    Registration* get_registration(Partition const&, URL::URL const& scope_url);
    Registration* registration_by_id(Web::ServiceWorker::ServiceWorkerRegistrationId);
    Registration* match_service_worker_registration(Partition const&, URL::URL const& client_url);
    void remove_registration(Registration&);
    Optional<Web::ServiceWorker::ServiceWorkerId> get_newest_worker(Registration const&) const;
    Web::ServiceWorker::ServiceWorkerRegistrationSnapshot snapshot_of(Registration const&) const;
    Optional<Web::ServiceWorker::ServiceWorkerDescriptor> descriptor_of(Optional<Web::ServiceWorker::ServiceWorkerId>) const;

    static Optional<Partition> partition_of(CanonicalEnvironmentSettingsObject const&, bool has_cross_site_ancestor);
    static RegistrationKey registration_key(Partition const&, URL::URL const& scope_url);

    BrowsingSession& m_session;

    HashMap<RegistrationKey, NonnullOwnPtr<Registration>, RegistrationKeyTraits> m_registration_map;
    Vector<NonnullOwnPtr<Registration>> m_unregistered_registrations;

    Vector<PartitionTermination> m_partition_terminations;
    u64 m_next_heartbeat_id { 0 };

    Vector<ClientsRequest> m_clients_requests;
    Vector<ClientsQuery> m_clients_queries;
    u64 m_next_clients_request_id { 0 };
    u64 m_next_clients_query_id { 0 };

    // FIXME: Settle the navigation of a navigable whose navigation ends without a new document, such as one whose
    //        response has a 204 status.
    struct ClientNavigation {
        u64 id { 0 };
        Web::ServiceWorker::ServiceWorkerId worker_id { 0 };
        Web::ServiceWorker::ServiceWorkerRequestId request_id { 0 };
        WeakPtr<CanonicalNavigable> navigable;
        void const* client_process { nullptr };
        URL::Origin worker_origin;
        Optional<Utf16String> started_navigation_id;
    };
    void resolve_client_navigation(ClientNavigation const&);
    void request_clients(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerRequestId, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType, bool is_client_navigation);
    void finish_client_navigation(u64 navigation_id, Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot> const&);
    Vector<ClientNavigation> m_client_navigations;
    u64 m_next_client_navigation_id { 0 };

    HashMap<Web::ServiceWorker::ServiceWorkerId, NonnullOwnPtr<ServiceWorkerRecord>> m_service_workers;

    // https://w3c.github.io/ServiceWorker/#dfn-scope-to-job-queue-map
    HashMap<RegistrationKey, JobQueue, RegistrationKeyTraits> m_scope_to_job_queue_map;

    Vector<Web::ServiceWorker::ServiceWorkerRegistrationId> m_registrations_to_store;
    bool m_storing_is_scheduled { false };

    Vector<OngoingUpdate> m_ongoing_updates;
    Vector<ReadyRequest> m_ready_requests;

    Vector<ControlledClient> m_controlled_clients;

    struct ScheduledSoftUpdate {
        Web::ServiceWorker::ServiceWorkerRegistrationId registration_id { 0 };
        NonnullRefPtr<Core::Timer> timer;
    };
    Vector<ScheduledSoftUpdate> m_scheduled_soft_updates;
    Vector<WaitingClientsGet> m_clients_gets_waiting_for_execution_ready;
    ServiceWorkerCacheStorage m_cache_storage;
    u64 m_max_size_of_changed_imports { MAX_SIZE_OF_CHANGED_IMPORTS };

    HashMap<NavigationFetchEventId, NavigationFetchEvent> m_navigation_fetch_events;

    struct NavigationPreload {
        NonnullRefPtr<ServiceWorkerNavigationPreload> preload;
        Web::ServiceWorker::ServiceWorkerId service_worker { 0 };
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
    };
    HashMap<NavigationFetchEventId, NavigationPreload> m_navigation_preloads;
    NavigationFetchEventId m_next_navigation_fetch_event_id { 0 };

    Web::ServiceWorker::ServiceWorkerRegistrationId m_next_registration_id { 0 };
    Web::ServiceWorker::ServiceWorkerId m_next_service_worker_id { 0 };
    u64 m_next_job_id { 0 };
};

}
