/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/Root.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Reply.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <WebContent/Worker/Forward.h>

class ServiceWorkerFetchServerEndpoint;
class ServiceWorkerResponseBodySinkEndpoint;

namespace Web::HTML {

class Script;

}

namespace WebWorker {

// https://w3c.github.io/ServiceWorker/#dfn-service-worker
class ServiceWorkerHost
    : public RefCounted<ServiceWorkerHost>
    , public Weakable<ServiceWorkerHost> {
public:
    GC_HOLDS_NO_CELL_EDGES;

    explicit ServiceWorkerHost(Web::ServiceWorker::ServiceWorkerStartRequest, IPC::Reply<Web::ServiceWorker::RunServiceWorkerResult, Vector<String>>);
    ~ServiceWorkerHost();

    void start(GC::Ref<Web::Page>);

    void terminate();
    void run_closing_steps();

    void service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor const&);
    void registration_state_changed(Web::ServiceWorker::ServiceWorkerRegistrationId, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> const& source);
    void registration_update_via_cache_changed(Web::ServiceWorker::ServiceWorkerRegistrationId, Web::ServiceWorker::ServiceWorkerUpdateViaCache);
    void dispatch_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent, AK::Duration timeout, IPC::Reply<bool>);
    void dispatch_message_event(Web::ServiceWorker::ServiceWorkerMessageSource, URL::Origin const&, Web::HTML::SerializedTransferRecord, AK::Duration timeout);

    void connect_fetch_channel(IPC::ChannelEnd<ServiceWorkerFetchServerEndpoint>, Optional<Web::HTML::EnvironmentId> client, Optional<Web::HTML::EnvironmentId> script_request_client);
    void fetch_connection_closed(ServiceWorkerFetchConnection&);
    using FetchEventReply = IPC::Reply<Web::ServiceWorker::FetchEventOutcome, Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>>>;
    void dispatch_fetch_event(ServiceWorkerFetchConnection&, Web::ServiceWorker::FetchEventId, Web::ServiceWorker::FetchEventRequest, FetchEventReply reply);
    void cancel_fetch(ServiceWorkerFetchConnection&, Web::ServiceWorker::FetchEventId, Optional<ByteBuffer> serialized_abort_reason);
    void fetch_event_did_settle(u64 dispatch_id, Web::ServiceWorker::FetchEventOutcome, Web::Fetch::Infrastructure::ResponseView*, Web::Streams::ReadableStreamDefaultReader* response_body_reader);
    void fetch_event_did_end(u64 dispatch_id);
    void navigation_preload_settled(ServiceWorkerFetchConnection&, Web::ServiceWorker::FetchEventId, Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body);

private:
    void set_up_service_worker_global_scope(GC::Ref<Web::Page>);
    void run_service_worker_from_its_script_resources();
    bool finish_setting_up_service_worker_global_scope(GC::Ref<Web::Fetch::Infrastructure::ResponseView>);
    void run_module_service_worker(GC::Ref<Web::Fetch::Infrastructure::ResponseView>, Core::ImmutableBytes);
    void run_service_worker(GC::Ref<Web::HTML::Script>, GC::Ref<Web::Fetch::Infrastructure::ResponseView>);
    void lifecycle_event_finished(bool failed);
    void pending_events_changed(bool has_pending_events);
    void extended_event_did_end(u64 event_id);
    void report_pending_events();

    Web::ServiceWorker::ServiceWorkerStartRequest m_request;
    IPC::Reply<Web::ServiceWorker::RunServiceWorkerResult, Vector<String>> m_start_reply;

    GC::Root<Web::Page> m_page;
    GC::Root<Web::ServiceWorker::ServiceWorkerGlobalScope> m_global_scope;
    GC::Root<Web::HTML::WorkerEnvironmentSettingsObject> m_settings_object;

    // A fetch event, from when a process sends it until the body of the worker's response ends.
    struct FetchEventInFlight {
        AK_ALLOC_WITH_KMALLOC;

        FetchEventReply reply;
        WeakPtr<ServiceWorkerFetchConnection> connection;
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
        u64 dispatch_id { 0 };
        Optional<Web::ServiceWorker::FetchEventRequest> request_waiting_for_dispatch {};
        GC::Root<Web::DOM::AbortController> abort_controller {};
        RefPtr<ServiceWorkerResponseBodySource> response_body {};
    };

    struct NavigationPreloadResult {
        Optional<Web::ServiceWorker::FetchEventResponse> response;
        Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body;
    };

    // The preload of the navigation of a fetch event, from when the Hub sends the event until the event is no
    // longer active.
    struct NavigationPreload {
        AK_ALLOC_WITH_KMALLOC;

        WeakPtr<ServiceWorkerFetchConnection> connection;
        Web::ServiceWorker::FetchEventId fetch_id { 0 };
        u64 dispatch_id { 0 };
        GC::Root<Web::WebIDL::Promise> preload_response;
        Optional<NavigationPreloadResult> result_waiting_for_dispatch;
        GC::Root<Web::Fetch::Response> preload_response_object;
    };

    NavigationPreload* navigation_preload_with_dispatch_id(u64 dispatch_id);
    void settle_navigation_preload(NavigationPreload&, NavigationPreloadResult);

    bool can_dispatch_fetch_events() const;
    void dispatch_waiting_fetch_events();
    void run_fetch_event_task(FetchEventInFlight&);
    void abort_fetch_event(FetchEventInFlight&, Optional<ByteBuffer> const& serialized_abort_reason);
    FetchEventInFlight* fetch_event_in_flight(ServiceWorkerFetchConnection const&, Web::ServiceWorker::FetchEventId);
    FetchEventInFlight* fetch_event_with_dispatch_id(u64 dispatch_id);
    void forget_fetch_event(FetchEventInFlight const&);

    Vector<NonnullRefPtr<ServiceWorkerFetchConnection>> m_fetch_connections;
    Vector<NonnullOwnPtr<FetchEventInFlight>> m_fetch_events;
    Vector<NonnullOwnPtr<NavigationPreload>> m_navigation_preloads;
    u64 m_next_fetch_dispatch_id { 0 };
    bool m_is_running { false };
    bool m_global_scope_is_set_up { false };
    bool m_has_active_extended_events { false };
    bool m_reported_pending_events { false };

    Optional<IPC::Reply<bool>> m_lifecycle_reply;
    RefPtr<Core::Timer> m_lifecycle_event_deadline_timer;
    HashMap<u64, NonnullRefPtr<Core::Timer>> m_extended_event_deadline_timers;
};

}
