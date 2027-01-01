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
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ReplyScope.h>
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

class ServiceWorkerFetchClientEndpoint;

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

    void report_violation_of_environment(Web::HTML::EnvironmentId const&, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective, URL::URL const& resource) const;

private:
    Variant<WeakPtr<WebContentClient>, WeakPtr<WebWorkerClient>> m_connection;
};

struct ServiceWorkerClientEnvironment {
    ServiceWorkerClientConnection connection;
    CanonicalEnvironmentSettingsObject const& settings;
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

    using HubFetchEventId = u64;
    Optional<HubFetchEventId> handle_fetch_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const&, Web::Fetch::Infrastructure::Request const&, NavigationFrame, Function<void(Web::ServiceWorker::FetchEventResult)> on_complete);

    Optional<HubFetchEventId> handle_fetch_of_worker_script(CanonicalWorkerEnvironmentSettingsObject const& reserved_client, Web::Fetch::Infrastructure::Request const&, Function<void(Web::ServiceWorker::FetchEventResult)> on_complete);

    // The fetch was stopped before its fetch event settled, so on_complete never runs.
    void cancel_hub_fetch_event(HubFetchEventId);

    void cancel_navigation_preload(HubFetchEventId);
    Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match_reserved_client_of_worker(ServiceWorkerClientEnvironment const&, URL::URL const& url);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> reserved_client_became_window(Web::HTML::EnvironmentId const& reserved_client_id, Web::HTML::EnvironmentId const& window_id);
    static void environment_became_execution_ready(Web::HTML::EnvironmentId const&);
    static void navigable_did_activate_document(CanonicalNavigable const&, Optional<Utf16String const&> navigation_id);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> client_inherits_active_service_worker(Web::HTML::EnvironmentId const& client_id, Web::HTML::EnvironmentId const& creator_id);
    static void client_has_no_active_service_worker(Web::HTML::EnvironmentId const&);
    static Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker_of_client(Web::HTML::EnvironmentId const&);

    void schedule_job(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerJobRequest, IPC::Reply<Web::ServiceWorker::ServiceWorkerJobResult> reply);
    void get_registration(ServiceWorkerClientEnvironment const&, URL::URL client_url, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>> reply);
    void get_registrations(ServiceWorkerClientEnvironment const&, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>> reply);
    void get_ready_registration(ServiceWorkerClientEnvironment const&, URL::URL creation_url, IPC::Reply<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> reply);
    void client_did_dispatch_dom_content_loaded(Web::HTML::EnvironmentId const&);

    bool is_service_worker_agent(Web::HTML::WorkerAgentId) const;
    void service_worker_did_use_script(Web::HTML::WorkerAgentId, URL::URL);
    void service_worker_did_fetch_imported_script_from_network(Web::HTML::WorkerAgentId);
    void service_worker_did_import_script(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerScriptResource);
    void service_worker_did_call_skip_waiting(Web::HTML::WorkerAgentId, IPC::Reply<>);
    void service_worker_did_change_pending_events(Web::HTML::WorkerAgentId, bool has_pending_events);
    void terminate_service_worker_for_testing(Web::ServiceWorker::ServiceWorkerId, bool kill_process);

    void navigation_preload(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerRegistrationId, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation, ByteString header_value, IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState>> reply);
    void service_worker_did_request_claim(Web::HTML::WorkerAgentId, IPC::Reply<bool> reply);
    void service_worker_did_request_client_navigation(Web::HTML::WorkerAgentId, String const& client_id, URL::URL const&, IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply);
    void connect_fetch_channel(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId, IPC::Reply<bool, Optional<IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint>>> reply);
    void cache_storage_operation(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::CacheStorageRequest const&, IPC::Reply<Web::ServiceWorker::CacheStorageResult> reply);
    void cache_objects_were_released(Web::HTML::EnvironmentId const& client, ReadonlySpan<Web::ServiceWorker::CacheId>);
    u64 storage_usage(ServiceWorkerClientEnvironment const&);
    void client_did_fetch_subresource(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId);
    void service_worker_did_request_clients(Web::HTML::WorkerAgentId, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType, IPC::Reply<Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply);

    void post_message_to_service_worker(ServiceWorkerClientEnvironment const&, Web::ServiceWorker::ServiceWorkerClientSnapshot, Web::ServiceWorker::ServiceWorkerId, Web::HTML::SerializedTransferRecord);
    void service_worker_did_post_message_to_service_worker(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerId, Web::HTML::SerializedTransferRecord);
    void service_worker_did_post_message_to_client(Web::HTML::WorkerAgentId, String const& client_id, Web::HTML::SerializedTransferRecord);
    void service_worker_process_did_exit(Web::HTML::WorkerAgentId);

    void load_stored_registrations();
    void load_stored_caches();

    // Clearing a registration does not by itself clear the origin's caches, or vice versa.
    ErrorOr<void> clear_registrations_since(UnixDateTime, Function<bool(URL::Origin const&)> const& matches = {});
    ErrorOr<void> clear_caches_since(UnixDateTime, Function<bool(URL::Origin const&)> const& matches = {});
    bool clear_site_data_since(UnixDateTime);
    void clear_site_data_of(Web::StorageAPI::StorageKey const&);

    Vector<Web::HTML::SerializedEnvironmentSettingsObject> settings_of_job_clients_for_testing() const;
    void clear_registrations_for_testing(URL::Origin const& top_level_origin);
    void reload_stored_registrations_for_testing(URL::Origin const& top_level_origin);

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
        Optional<URL::Origin> top_level_origin;

        // https://w3c.github.io/ServiceWorker/#dfn-script-resource-map
        Vector<Web::ServiceWorker::ServiceWorkerScriptResource> script_resources;
        bool script_resources_are_stored { false };

        // https://w3c.github.io/ServiceWorker/#dfn-set-of-used-scripts
        Vector<URL::URL> set_of_used_scripts;

        // https://w3c.github.io/ServiceWorker/#dfn-force-bypass-cache-for-import-scripts-flag
        bool force_bypass_cache_for_import_scripts { false };
        Vector<MessageWaitingForRun> messages_waiting_for_run;
        bool activate_event_waits_for_run { false };

        RefPtr<Core::Timer> heartbeat_timer;
        bool unanswered_heartbeat { false };
        RefPtr<Web::ServiceWorker::FetchEventChannel> fetch_channel_of_hub;
    };

    struct HubFetchEvent {
        Web::ServiceWorker::ServiceWorkerId service_worker { 0 };
        WeakPtr<Web::ServiceWorker::FetchEventChannel> channel;
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
        Web::HTML::EnvironmentId reserved_client;
        Function<void(Web::ServiceWorker::FetchEventResult)> on_complete;
    };
    Optional<HubFetchEventId> handle_fetch(Optional<Partition> const&, Web::HTML::EnvironmentId const& reserved_client, Web::Fetch::Infrastructure::Request const&, NavigationFrame, Function<void(Web::ServiceWorker::FetchEventResult)> on_complete);
    void service_worker_stopped_before_hub_fetch_event_settled(HubFetchEventId, Web::ServiceWorker::FetchEventRequest, Function<void(Web::ServiceWorker::FetchEventResult)> on_settled);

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
        bool awaiting_snapshot { true };
    };

    using OnClients = Function<void(Vector<Web::ServiceWorker::ServiceWorkerClientSnapshot>)>;

    struct ClientsRequest {
        AK_ALLOC_WITH_KMALLOC;

        Web::ServiceWorker::ServiceWorkerId worker_id { 0 };
        OnClients on_clients;
        Vector<MatchedClient> clients;
        IPC::ReplyScope queries;
    };

    struct WaitingClientsGet {
        Web::HTML::WorkerAgentId agent_id { 0 };
        String client_id;
        OnClients on_clients;
    };

    struct JobClient {
        ServiceWorkerClientConnection connection;
        Web::HTML::EnvironmentId environment_id;
        IPC::Reply<Web::ServiceWorker::ServiceWorkerJobResult> reply;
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
        HashMap<size_t, NonnullRefPtr<ServiceWorkerScriptFetch>> pending_script_fetches;
        Vector<Web::ServiceWorker::ServiceWorkerScriptResource> updated_resource_map;
        bool has_updated_resources { false };

        void cancel_fetches() const;
    };

    struct ReadyRequest {
        Web::HTML::EnvironmentId environment_id;
        IPC::Reply<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> reply;
        Partition partition;
        URL::URL creation_url;
    };

    Optional<Web::ServiceWorker::ServiceWorkerControllerMatch> match_reserved_client(Optional<Partition> const&, Web::HTML::EnvironmentId const& reserved_client, URL::URL const& url);
    static Optional<Partition> partition_of_reserved_client_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const&);
    RefPtr<Web::ServiceWorker::FetchEventChannel> fetch_channel_of_hub(ServiceWorkerRecord&);
    ControlledClient* controlled_client(Web::HTML::EnvironmentId const&);
    ControlledClient const* controlled_client(Web::HTML::EnvironmentId const&) const;
    bool is_using(ControlledClient const&, Registration const&) const;
    bool any_service_worker_client_is_using(Registration const&) const;
    void handle_service_worker_client_unload(Web::HTML::EnvironmentId const&);
    void finish_clients_gets_waiting_for(Web::HTML::EnvironmentId const&);
    void notify_controller_change(Web::HTML::EnvironmentId const&, Web::ServiceWorker::ServiceWorkerDescriptor const&);

    struct HostedClient {
        ServiceWorkerClientConnection connection;
        CanonicalEnvironmentSettingsObject const& settings;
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
    void did_fetch_imported_script_to_check(u64 job_id, size_t resource_index, ServiceWorkerScriptFetch::Result);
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
    bool run_service_worker(ServiceWorkerRecord&);
    void send_message_to_running_worker(ServiceWorkerRecord&, MessageWaitingForRun);
    void install(ServiceWorkerRecord&);
    void finish_install(ServiceWorkerRecord&, bool install_failed);
    void activate(Registration&);
    void resolve_ready_requests();
    void dispatch_activate_event(ServiceWorkerRecord&);
    void finish_activate(ServiceWorkerRecord&);
    void try_activate(Registration&);
    void unregister(RegistrationKey const& job_queue_key, Job&);
    void try_clear_registration(Registration&);
    void clear_registration(Registration&);
    void update_registration_state(Registration&, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerId> source);
    void update_worker_state(ServiceWorkerRecord&, Web::ServiceWorker::ServiceWorkerState);

    void service_worker_did_run(Web::HTML::WorkerAgentId, Web::ServiceWorker::RunServiceWorkerResult, Vector<String> event_types_to_handle);
    void service_worker_did_finish_lifecycle_event(Web::HTML::WorkerAgentId, Web::ServiceWorker::ServiceWorkerLifecycleEvent, bool succeeded);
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

    bool ensure_stored_registrations_loaded();
    void load_stored_registrations(Function<bool(Partition const&)> const& is_wanted);
    void continue_activation_of_loaded_registrations(Vector<Web::ServiceWorker::ServiceWorkerRegistrationId> const&);
    void schedule_storing(Registration&);
    void store_changed_registrations();
    void store_registration(Registration&);
    void forget_stored_registration(Registration&, KeepWorkersRunnable);
    Optional<Vector<Web::ServiceWorker::ServiceWorkerScriptResource>> script_resource_map_of(ServiceWorkerRecord const&) const;
    ErrorOr<void> clear_registrations_matching(Function<bool(Partition const&, UnixDateTime)> const&);
    ErrorOr<void> delete_pending_registrations(Function<bool(RegistrationKey const&)> const&);
    ErrorOr<void> delete_pending_registrations_for(RegistrationKey const&);
    void finish_clients_request_if_described(ClientsRequest&);
    void finish_clients_request(ClientsRequest&);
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

    static Optional<Partition> partition_of(CanonicalEnvironmentSettingsObject const&);
    static RegistrationKey registration_key(Partition const&, URL::URL const& scope_url);

    BrowsingSession& m_session;

    HashMap<RegistrationKey, NonnullOwnPtr<Registration>, RegistrationKeyTraits> m_registration_map;
    Vector<NonnullOwnPtr<Registration>> m_unregistered_registrations;
    bool m_registration_load_failed { false };

    struct PendingRegistrationDeletion {
        RegistrationKey key;
        UnixDateTime last_write;
    };
    HashMap<Web::ServiceWorker::ServiceWorkerRegistrationId, PendingRegistrationDeletion> m_pending_registration_deletions;

    Vector<PartitionTermination> m_partition_terminations;

    Vector<NonnullOwnPtr<ClientsRequest>> m_clients_requests;

    // FIXME: Settle the navigation of a navigable whose navigation ends without a new document, such as one whose
    //        response has a 204 status.
    struct ClientNavigation {
        Web::HTML::WorkerAgentId agent_id;
        IPC::Reply<Optional<Web::ServiceWorker::ServiceWorkerJobError>, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot>> reply;
        WeakPtr<CanonicalNavigable> navigable;
        URL::Origin worker_origin;
        Optional<Utf16String> started_navigation_id;
    };
    void resolve_client_navigation(ClientNavigation);
    void request_clients(Web::HTML::WorkerAgentId, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType, OnClients);
    Vector<ClientNavigation> m_client_navigations;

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

    HashMap<HubFetchEventId, HubFetchEvent> m_hub_fetch_events;

    struct NavigationPreload {
        NonnullRefPtr<ServiceWorkerNavigationPreload> preload;
        Web::ServiceWorker::ServiceWorkerId service_worker { 0 };
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
    };
    HashMap<HubFetchEventId, NavigationPreload> m_navigation_preloads;
    HubFetchEventId m_next_hub_fetch_event_id { 0 };

    Web::ServiceWorker::ServiceWorkerRegistrationId m_next_registration_id { 0 };
    Web::ServiceWorker::ServiceWorkerId m_next_service_worker_id { 0 };
    u64 m_next_job_id { 0 };
};

}
