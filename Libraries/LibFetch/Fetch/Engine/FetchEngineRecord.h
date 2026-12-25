/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/StringView.h>
#include <AK/ThreadID.h>
#include <AK/Variant.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/EngineCommand.h>
#include <LibFetch/Fetch/Engine/EngineEventSink.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>
#include <LibFetch/Fetch/Engine/NetworkLoader.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>

namespace Web::Fetch::Infrastructure {

class PreflightCache;

}

namespace Web::Fetch::Engine {

class AuthenticationEntries;
class FetchEngineRecords;
class FetchExecutor;
class KnownHSTSHostProvider;
class FetchLoad;

// How the agent answers a manual redirect that main fetch handed over.
enum class RedirectAnswer : u8 {
    Follow,
    AcceptAsFinal,
    Abandon,
};

// What the fetch engine keeps of a fetch it has started. Every method runs on the engine's loop, and so does the
// record's destruction.
class FETCH_API FetchEngineRecord final : public RefCounted<FetchEngineRecord> {
public:
    ~FetchEngineRecord();

    [[nodiscard]] FetchId fetch_id() const { return m_fetch_id; }
    [[nodiscard]] EngineEventSink& event_sink() { return *m_event_sink; }

    // Reports what happened to one of the fetch's RequestServer requests to the agent that started the fetch.
    void report_network_activity(RequestId request_id, TransportId transport_id, Event::TransportActivity::Activity activity)
    {
        ASSERT(is_on_owner_thread());
        m_event_sink->handle_event(Event::TransportActivity { .request_id = request_id, .transport_id = transport_id, .activity = move(activity) });
    }

    void report_network_activity(Event::FetchNetworkActivity activity)
    {
        ASSERT(is_on_owner_thread());
        m_event_sink->handle_event(move(activity));
    }

    [[nodiscard]] bool can_wait_at_network_phase(NetworkPhase) const;

    void wait_at_network_phase(Event::FetchNetworkActivity, Function<void(NetworkDecision)> resume);

    enum class NetworkInterceptionAnswerResult : u8 {
        Settled,
        // The interception was settled before, or the id names another continuation, so the answer is dropped.
        NotOpen,
        // The decision does not apply to the interception's phase.
        Invalid,
    };
    [[nodiscard]] NetworkInterceptionAnswerResult resolve_network_interception(ContinuationId, NetworkDecision);

    // A stop, abort or termination of the fetch resumes with a network error.
    void wait_for_handle_fetch(Infrastructure::FetchParams const&, NonnullRefPtr<Infrastructure::Request>, Function<void(RefPtr<Infrastructure::Response>)> resume);
    void resolve_handle_fetch(ContinuationId, RefPtr<Infrastructure::Response>);

    // A stop, abort or termination of the fetch runs the steps.
    void wait_for_credentials(Function<void()> on_stop);
    void did_stop_waiting_for_credentials();

    [[nodiscard]] CorsPreflightId start_cors_preflight();

    void report_violation(ContentSecurityPolicy::RequestViolation violation)
    {
        ASSERT(is_on_owner_thread());
        m_event_sink->handle_event(Event::ViolationReport { .violation = move(violation) });
    }

    // Those of the agent that started the fetch.
    [[nodiscard]] NetworkActivityObservers const& network_activity_observers() const { return m_network_activity_observers; }

    // The transport of the response body the fetch receives, which stopping, aborting or terminating the fetch stops.
    void set_body_transport(FetchBodyDeliveryGate::Transport&);
    void stop_body_transport(BodyStopReason = BodyStopReason::Stopped);

    // The transport of the response body a CORS preflight for the fetch receives, which stopping, aborting or
    // terminating the fetch leaves alone.
    void set_cors_preflight_body_transport(FetchBodyDeliveryGate::Transport&);
    void stop_cors_preflight_body_transport();

    // For a stop, abort or termination of the fetch: ends main fetch's wait for a preload, abandons the redirect
    // continuation that is open, and any opened later, settles the network interception that is open with FailFetch,
    // and stops the fetch's body transport.
    void stop();

    void add_network_transport(NetworkTransportHandle&, FetchBodyDeliveryGate&);

    // Marks the channel as the body of a response handed over to the agent that started the fetch, with the id of that
    // delivery. A Closed channel, whose body has arrived whole, is not marked.
    void deliver_body(FetchByteChannel&);

    // Opens the continuation of a manual redirect the fetch hands over, which waits for the agent's answer. The
    // redirect's response arrived through the given network transport, if any, and is kept for the handover.
    void open_redirect_continuation(NetworkTransportHandle*, NonnullRefPtr<Infrastructure::Response>);
    [[nodiscard]] Optional<ContinuationId> open_redirect_continuation_id() const;
    [[nodiscard]] RefPtr<Infrastructure::Response> take_manual_redirect_response();

    enum class RedirectAnswerResult : u8 {
        Settled,
        // The continuation was settled before, or the id names another one.
        NotOpen,
        // Main fetch has not handed the redirect over yet.
        NotHandedOver,
    };
    // Settles the open continuation with the agent's answer once main fetch has handed the redirect over. Following also
    // lets main fetch run again.
    [[nodiscard]] RedirectAnswerResult resolve_redirect(ContinuationId, RedirectAnswer);

    // Starts a load of the fetch's request, which main fetch runs.
    [[nodiscard]] NonnullRefPtr<FetchLoad> start_load();

    // Main fetch hands a response over to the agent that started the fetch, unless main fetch has ended. Main fetch has
    // ended before the agent receives the delivery, and the fetch ends after it if nothing else is left.
    void main_fetch_hands_over(Event::ResponseDelivery);
    [[nodiscard]] bool main_fetch_has_ended() const { return m_main_fetch.has<MainFetchEnded>(); }
    // Main fetch can no longer hand a response over. Does nothing once main fetch has ended.
    void main_fetch_cannot_hand_over();

    [[nodiscard]] KnownHSTSHostProvider& known_hsts_host_provider();
    [[nodiscard]] AuthenticationEntries& authentication_entries();
    [[nodiscard]] Infrastructure::PreflightCache& preflight_cache();

    // The loader of the fetch's network requests, which its agent gave with its start, kept until the fetch ends.
    void set_network_loader(NonnullRefPtr<NetworkLoader>);
    [[nodiscard]] NetworkLoader& network_loader();

    // Defers main fetch's work through the engine's executor; work deferred once the engine is gone never runs.
    void defer(Function<void()>);

    // Whether a stop, abort or termination of the fetch has reached the engine.
    [[nodiscard]] bool is_stopped() const { return m_stopped; }

    // Main fetch may wait for a preload's response, as the fetch's preloaded response candidate was pending when main
    // fetch's in-parallel steps started.
    void expect_preload_resolution();
    [[nodiscard]] bool has_preload_candidate() const { return !m_preload_wait_resolution.has<NoPreloadWait>(); }
    // Main fetch waits for a preload's response, until the agent resolves the wait or the fetch is stopped, aborted
    // or terminated. A resolution that came before main fetch waited resumes it at once.
    void wait_for_preload(Function<void(RefPtr<Infrastructure::Response>)> resume);
    // Resumes main fetch with the preload's response, or null for a cancelled preload, or keeps it for main fetch's
    // wait. Returns false for a second resolution.
    [[nodiscard]] bool resolve_preload_wait(RefPtr<Infrastructure::Response>);

    // Whether the fetch has ended: main fetch has ended, no load is live and no redirect continuation is open.
    [[nodiscard]] bool has_ended() const { return m_ended; }

private:
    friend class FetchEngineRecords;
    friend class FetchLoad;

    FetchEngineRecord(FetchEngineRecords&, FetchId, NonnullOwnPtr<EngineEventSink>, NonnullRefPtr<NetworkActivityObservers const>);

    [[nodiscard]] bool is_on_owner_thread() const { return m_owner_thread.is_current_thread(); }

    // Closes the open redirect continuation, releasing the lease of its network transport and stopping the body
    // transport.
    void close_redirect_continuation(BodyStopReason = BodyStopReason::Stopped);
    void abandon_redirect();
    void did_end_load();
    // Main fetch's end drops a preload's response that came before main fetch waited for it.
    void set_main_fetch_ended();
    void end_main_fetch();
    // Sends the fetch's end as its last event once nothing keeps the fetch from ending.
    void end_fetch_unless_anything_is_left();

    AK::ThreadID m_owner_thread { AK::ThreadID::current() };
    WeakPtr<FetchEngineRecords> m_records;
    FetchId m_fetch_id;
    NonnullOwnPtr<EngineEventSink> m_event_sink;
    NonnullRefPtr<NetworkActivityObservers const> m_network_activity_observers;
    WeakPtr<FetchBodyDeliveryGate::Transport> m_body_transport;
    WeakPtr<FetchBodyDeliveryGate::Transport> m_cors_preflight_body_transport;

    struct RedirectContinuation {
        ContinuationId id;
        WeakPtr<NetworkTransportHandle> network_transport;
    };
    Optional<RedirectContinuation> m_redirect_continuation;
    RefPtr<NetworkLoader> m_network_loader;
    RefPtr<Infrastructure::Response> m_manual_redirect_response;

    struct NetworkInterception {
        ContinuationId id;
        NetworkPhase phase;
        Function<void(NetworkDecision)> resume;
    };
    Optional<NetworkInterception> m_network_interception;

    struct HandleFetchWait {
        ContinuationId id;
        Function<void(RefPtr<Infrastructure::Response>)> resume;
    };
    Optional<HandleFetchWait> m_handle_fetch_wait;

    Function<void()> m_stop_waiting_for_credentials;

    bool m_stopped { false };

    struct MainFetchRunning { };
    struct MainFetchWaitsForPreload {
        Function<void(RefPtr<Infrastructure::Response>)> resume;
    };
    struct MainFetchEnded { };
    Variant<MainFetchRunning, MainFetchWaitsForPreload, MainFetchEnded> m_main_fetch { MainFetchRunning {} };

    struct NoPreloadWait { };
    struct PreloadWaitUnresolved { };
    struct PreloadWaitResolvedEarly {
        RefPtr<Infrastructure::Response> response;
    };
    struct PreloadWaitResolved { };
    Variant<NoPreloadWait, PreloadWaitUnresolved, PreloadWaitResolvedEarly, PreloadWaitResolved> m_preload_wait_resolution { NoPreloadWait {} };
    size_t m_live_load_count { 0 };
    bool m_ended { false };
};

// One load of a fetch's request: from its start until its transport will deliver nothing more.
class FETCH_API FetchLoad final : public RefCounted<FetchLoad> {
public:
    // The load has resolved its pending response, possibly with a network error.
    void did_give_response();
    // Ends the load, unless it has ended already.
    void end();
    // Ends the load at its last callback. Main fetch can no longer hand a response over if the load has not resolved its
    // pending response.
    void end_at_its_last_callback();
    [[nodiscard]] bool has_ended() const { return m_ended; }

private:
    friend class FetchEngineRecord;

    explicit FetchLoad(FetchEngineRecord&);

    NonnullRefPtr<FetchEngineRecord> m_record;
    bool m_gave_response { false };
    bool m_ended { false };
};

// The records of the fetches an engine has started, by fetch id, and the network transports it controls. A record stays
// only while something else holds it. Every method, and each record's destruction, runs on the loop the records were
// created on.
class FETCH_API FetchEngineRecords : public Weakable<FetchEngineRecords> {
    AK_MAKE_NONCOPYABLE(FetchEngineRecords);
    AK_MAKE_NONMOVABLE(FetchEngineRecords);

public:
    // The agent whose commands start and stop the fetches.
    class FETCH_API Agent {
    public:
        AK_ALLOC_WITH_KMALLOC;

        virtual ~Agent() = default;

        // Called for a command no honest agent could have posted.
        virtual void misbehaved(StringView reason);
    };

    explicit FetchEngineRecords(NonnullOwnPtr<Agent>);
    ~FetchEngineRecords();

    [[nodiscard]] static FetchId next_fetch_id();

    // Reports to the agent a command no honest agent could have posted.
    void agent_misbehaved(StringView reason) { m_agent->misbehaved(reason); }

    // The executor that runs the engine, which outlives the records.
    void attach_to_executor(FetchExecutor&);
    [[nodiscard]] FetchExecutor& executor();
    void defer(Function<void()>);

    // Reports to the agent a fetch id no higher than that of an earlier start, and returns null for it.
    [[nodiscard]] RefPtr<FetchEngineRecord> start(FetchId, NonnullOwnPtr<EngineEventSink>, NonnullRefPtr<NetworkActivityObservers const>);

    // Handles a stop, abort or termination of the fetch. Does nothing once the fetch's record is gone. Reports to the
    // agent a fetch id above that of every started fetch.
    void stop(FetchId);

    // An answer for a continuation that is not open, or for a fetch whose record is gone, is dropped.
    struct RedirectAnswerDropped { };
    struct RedirectAnswerMisbehaved { };
    using RedirectAnswerOutcome = Variant<NonnullRefPtr<FetchEngineRecord>, RedirectAnswerDropped, RedirectAnswerMisbehaved>;

    // Settles the open continuation the answer names, returning the fetch's record. Reports to the agent a fetch id
    // above every start, a continuation id above every offer, or an answer before the redirect's handover.
    [[nodiscard]] RedirectAnswerOutcome resolve_redirect(FetchId, ContinuationId, RedirectAnswer);
    void did_offer_continuation(Badge<FetchEngineRecord>, ContinuationId);

    // Settles the network interception the answer names. Drops an answer for a fetch whose record is gone. Reports to
    // the agent a fetch id above every start, a continuation id above every offer, or a decision its phase does not
    // take.
    void resolve_network_interception(Command::ResolveNetworkInterception);

    // Resolves the wait for handle fetch that the answer names. Drops an answer for a fetch whose record is gone, or
    // for a wait that is not open. Reports to the agent a fetch id above every start, or a continuation id above every
    // offer.
    void resolve_handle_fetch(Command::ResolveHandleFetch);

    // Resolves the preload wait of a started fetch's main fetch. Reports to the agent a fetch id above every start, then,
    // unless the record is gone, a response that is neither a network error nor one whose body is all its bytes, then,
    // unless main fetch has ended, a fetch with no preload candidate or a second resolution.
    void resolve_preload_wait(FetchId, RefPtr<Infrastructure::Response>);

    void add_network_transport(NetworkTransportHandle&, FetchBodyDeliveryGate&);
    // Does nothing once the transport is gone. Reports to the agent a zero id, or an id above every one registered.
    void control_network_transport(Command::TransportControl const&);

    void release_network_loaders();

    void remove(Badge<FetchEngineRecord>, FetchId);

    // Adding a network transport forgets those that are gone once the records hold twice as many as the last sweep left,
    // and at least this many.
    static constexpr size_t smallest_network_transport_count_to_sweep_at = 32;

private:
    [[nodiscard]] bool is_on_owner_thread() const { return m_owner_thread.is_current_thread(); }

    void forget_network_transports_that_are_gone();

    NonnullOwnPtr<Agent> m_agent;
    FetchExecutor* m_executor { nullptr };
    AK::ThreadID m_owner_thread { AK::ThreadID::current() };
    FetchId m_last_started_fetch_id { 0 };
    ContinuationId m_last_offered_continuation_id { 0 };
    HashMap<FetchId, FetchEngineRecord*> m_records;

    struct NetworkTransport {
        WeakPtr<NetworkTransportHandle> handle;
        NonnullRefPtr<FetchBodyDeliveryGate> delivery_gate;
    };
    HashMap<TransportId, NetworkTransport> m_network_transports;
    TransportId m_highest_registered_transport_id { 0 };
    size_t m_network_transport_count_to_sweep_at { smallest_network_transport_count_to_sweep_at };
};

}
