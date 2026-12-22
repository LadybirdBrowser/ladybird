/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibGC/Heap.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Bindings/RTCIceCandidate.h>
#include <LibWeb/Bindings/RTCPeerConnection.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaCapture/BlackVideoSource.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/PermissionsAPI/Permissions.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWeb/WebRTC/RTCDataChannel.h>
#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>
#include <LibWeb/WebRTC/RTCPeerConnection.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>
#include <LibWeb/WebRTC/RTCRtpTransceiver.h>
#include <LibWeb/WebRTC/RTCSctpTransport.h>
#include <LibWeb/WebRTC/RTCSessionDescription.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <LibWebRTCClient/Client.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/.
DOM::Event* web_rust_rtc_peer_connection_ice_event_create(HTML::EnvironmentSettingsObject&, FlatPtr candidate, FlatPtr sdp_mid, i32 sdp_m_line_index);
DOM::Event* web_rust_rtc_data_channel_event_create(HTML::EnvironmentSettingsObject&, RTCDataChannel*);
DOM::Event* web_rust_rtc_track_event_create(HTML::EnvironmentSettingsObject&, RTCRtpReceiver*, MediaCapture::MediaStreamTrack*, GC::Ref<MediaCapture::MediaStream> const* streams, size_t stream_count, RTCRtpTransceiver*);
bool web_rust_rtc_stats_report_resolve_promise(WebIDL::Promise const&, ReadonlyBytes reports);
void web_rust_rtc_resolve_promise_with_session_description_init(WebIDL::Promise const&, Bindings::RTCSdpType, FlatPtr sdp);
WebIDL::Promise* web_rust_rtc_peer_connection_react_to_generated_description(WebIDL::Promise const&, GC::Function<WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>>(Utf16String)>*);

// Called by Bindings/Rust/src/web_rtc/rtc_peer_connection.rs.
bool web_rtc_peer_connection_run_generated_sdp_steps(GC::Function<WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>>(Utf16String)>&, FlatPtr sdp, WebIDL::Promise** result, DOM::RustFFI::HookException*);
}

// Performs the steps that setLocalDescription() takes with the SDP of the description that it generated, for the Rust
// bindings, which writes the promise that they return, or puts what they threw into the slot of the exception and
// returns false.
bool web_rtc_peer_connection_run_generated_sdp_steps(GC::Function<WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>>(Utf16String)>& steps, FlatPtr sdp, WebIDL::Promise** result, DOM::RustFFI::HookException* exception)
{
    auto completion = steps.function()(Utf16String::from_raw(sdp));
    if (!DOM::completed_normally(*exception, completion))
        return false;
    *result = completion.release_value().ptr();
    return true;
}

GC_DEFINE_ALLOCATOR(RTCPeerConnection);

static String serialize_configuration_for_helper(RTCConfiguration const& configuration)
{
    JsonArray servers;
    for (auto const& server : configuration.ice_servers) {
        JsonArray urls;
        server.urls.visit(
            [&](Utf16String const& url) { urls.must_append(url.to_utf8()); },
            [&](auto const& entries) { for (auto const& url : entries) urls.must_append(url.to_utf8()); });
        JsonObject entry;
        entry.set("urls"sv, move(urls));
        entry.set("username"sv, server.username.value_or(Utf16String {}).to_utf8());
        entry.set("credential"sv, server.credential.value_or(Utf16String {}).to_utf8());
        servers.must_append(move(entry));
    }
    JsonObject config;
    config.set("ice_servers"sv, move(servers));
    config.set("ice_transport_policy"sv, idl_enum_to_string(configuration.ice_transport_policy).to_utf8());
    config.set("bundle_policy"sv, idl_enum_to_string(configuration.bundle_policy).to_utf8());
    config.set("ice_candidate_pool_size"sv, configuration.ice_candidate_pool_size);
    // Like other browsers, only reveal local addresses to pages that may capture audio, which could tell where the
    // user is anyway. Everyone else gets mDNS names in their place.
    // https://datatracker.ietf.org/doc/html/draft-ietf-mmusic-mdns-ice-candidates#section-3.1
    auto may_capture = PermissionsAPI::permission_state(Web::Permissions::PermissionName::Microphone) == PermissionsAPI::PermissionState::Granted;
    config.set("host_candidates"sv, may_capture ? "exposed"sv : "obfuscated"sv);
    return config.serialized();
}

WebIDL::ExceptionOr<GC::Ref<RTCPeerConnection>> RTCPeerConnection::create_for_constructor(HTML::EnvironmentSettingsObject& settings_object, RTCConfiguration const& configuration)
{
    if (!WebRTCAgent::the().is_ready())
        return WebIDL::OperationError::create("Unable to start the WebRTC helper"_utf16);
    auto* global_scope = HTML::global_window_or_worker_global_scope_if_any(settings_object);
    VERIFY(global_scope);
    auto connection = GC::Heap::the().allocate<RTCPeerConnection>(global_scope->this_impl(), configuration);
    if (!configuration.certificates.is_empty())
        return WebIDL::NotSupportedError::create("Custom RTC certificates are not supported"_utf16);
    auto result = WebRTCAgent::the().client()->try_create_peer_connection(connection->m_pc_id, serialize_configuration_for_helper(configuration));
    if (result.is_error()) {
        connection->m_is_closed = true;
        return WebIDL::OperationError::create("WebRTC helper disconnected during construction"_utf16);
    }
    if (!result.value().is_empty()) {
        connection->m_is_closed = true;
        return WebIDL::OperationError::create(Utf16String::from_utf8(result.value()));
    }
    WebRTCAgent::the().register_peer_connection(connection->m_pc_id, connection);
    return connection;
}

// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-setconfiguration
WebIDL::ExceptionOr<void> RTCPeerConnection::set_configuration(RTCConfiguration const& configuration)
{
    // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
    if (m_is_closed)
        return WebIDL::InvalidStateError::create("The peer connection is closed"_utf16);

    // 3. Set the configuration specified by configuration.
    // https://w3c.github.io/webrtc-pc/#set-the-configuration
    // 2. If configuration.certificates is set and the set of certificates differs from the ones used when connection
    //    was constructed, throw an InvalidModificationError.
    // NB: Construction rejects custom certificates.
    if (!configuration.certificates.is_empty())
        return WebIDL::InvalidModificationError::create("The certificates of a peer connection cannot be changed"_utf16);

    // 3. If the value of configuration.bundlePolicy is set and its value differs from the connection's bundle policy,
    //    throw an InvalidModificationError.
    if (configuration.bundle_policy != m_configuration.bundle_policy)
        return WebIDL::InvalidModificationError::create("The bundle policy of a peer connection cannot be changed"_utf16);

    // 4. If the value of configuration.rtcpMuxPolicy is set and its value differs from the connection's rtcpMux
    //    policy, throw an InvalidModificationError.
    if (configuration.rtcp_mux_policy != m_configuration.rtcp_mux_policy)
        return WebIDL::InvalidModificationError::create("The RTCP mux policy of a peer connection cannot be changed"_utf16);

    // 5. If the value of configuration.iceCandidatePoolSize is set and its value differs from the connection's
    //    previously set iceCandidatePoolSize, and setLocalDescription has already been called, throw an
    //    InvalidModificationError.
    if (configuration.ice_candidate_pool_size != m_configuration.ice_candidate_pool_size && m_set_local_description_was_called)
        return WebIDL::InvalidModificationError::create("The ICE candidate pool size cannot be changed after a local description is set"_utf16);

    // FIXME: The backend keeps gathering with its initial ICE servers and transport policy. Reject narrowing
    //        the policy to relay, since it would allow candidates the page has forbidden.
    if (configuration.ice_transport_policy == Bindings::RTCIceTransportPolicy::Relay && m_configuration.ice_transport_policy != Bindings::RTCIceTransportPolicy::Relay)
        return WebIDL::NotSupportedError::create("Restricting a peer connection to relayed candidates after it is constructed is not supported"_utf16);

    // 6. Let validatedServers be an empty list.
    // 7. If configuration.iceServers is defined, then run the following steps for each element:
    for (auto const& server : configuration.ice_servers) {
        // 1. Let urls be server.urls.
        // 2. If urls is a string, set urls to a list consisting of just that string.
        Vector<Utf16String> urls;
        server.urls.visit(
            [&](Utf16String const& url) { urls.append(url); },
            [&](auto const& entries) { urls.extend(entries); });

        // 3. If urls is empty, throw a "SyntaxError" DOMException.
        if (urls.is_empty())
            return WebIDL::SyntaxError::create("An ICE server needs at least one URL"_utf16);

        // 4. For each url in urls, run the validate an ICE server URL algorithm on url.
        // https://w3c.github.io/webrtc-pc/#dfn-validate-an-ice-server-url
        // 6. If scheme name is turn or turns, and either of server.username or server.credential do not exist,
        //    then throw an InvalidAccessError.
        // NB: The backend takes the other steps.
        for (auto const& url : urls) {
            auto utf8_url = url.to_utf8();
            auto is_turn = utf8_url.bytes_as_string_view().starts_with("turn:"sv, CaseSensitivity::CaseInsensitive)
                || utf8_url.bytes_as_string_view().starts_with("turns:"sv, CaseSensitivity::CaseInsensitive);
            if (is_turn && (!server.username.has_value() || !server.credential.has_value()))
                return WebIDL::InvalidAccessError::create("A TURN server needs a username and a credential"_utf16);
        }
    }
    auto* client = WebRTCAgent::the().existing_client();
    if (!client)
        return WebIDL::OperationError::create("The WebRTC helper is not running"_utf16);
    auto result = client->try_set_configuration(m_pc_id, serialize_configuration_for_helper(configuration));
    if (result.is_error())
        return WebIDL::OperationError::create("WebRTC helper disconnected while setting the configuration"_utf16);
    if (!result.value().is_empty())
        return WebIDL::SyntaxError::create(Utf16String::from_utf8(result.value()));

    // 8. Store configuration in the [[Configuration]] internal slot.
    m_configuration = configuration;
    return {};
}

RTCPeerConnection::RTCPeerConnection(GC::Ref<DOM::EventTarget> relevant_global_object, RTCConfiguration configuration)
    : DOM::EventTarget()
    , m_global_object(relevant_global_object)
    , m_configuration(move(configuration))
{
    auto& agent = WebRTCAgent::the();
    m_pc_id = agent.next_pc_id();
}

void RTCPeerConnection::finalize()
{
    auto& agent = WebRTCAgent::the();
    if (!m_is_closed) {
        if (auto* client = agent.existing_client())
            client->async_close_peer_connection(m_pc_id);
    }
    agent.unregister_peer_connection(m_pc_id);
    Base::finalize();
}

HTML::EnvironmentSettingsObject& RTCPeerConnection::relevant_settings_object() const
{
    return HTML::relevant_settings_object(HTML::relevant_window_or_worker_global_scope(*m_global_object));
}

void RTCPeerConnection::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_global_object);
    visitor.visit(m_sctp);
    visitor.visit(m_last_operation);
    visitor.visit(m_transceivers);
    visitor.visit(m_data_channels);
    visitor.visit(m_data_channels_by_id);
    visitor.visit(m_current_local_description);
    visitor.visit(m_pending_local_description);
    visitor.visit(m_current_remote_description);
    visitor.visit(m_pending_remote_description);
    visitor.visit(m_remote_streams);
    visitor.visit(m_remote_receivers_by_id);
    for (auto& [_, pipeline] : m_outgoing_audio_pipelines)
        visitor.visit(pipeline->track);
    for (auto& [_, video] : m_outgoing_video)
        visitor.visit(video.track);
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::chain_operation(GC::Ref<WebIDL::ReactionSteps> operation)
{
    if (m_is_closed)
        return WebIDL::create_rejected_promise_for(relevant_settings_object(), WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
    auto previous = m_last_operation;
    if (!previous)
        previous = WebIDL::create_resolved_promise_for(relevant_settings_object());
    m_last_operation = WebIDL::react_to_promise(*previous, operation, operation);
    return *m_last_operation;
}

void RTCPeerConnection::on_helper_died()
{
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    for (auto& [_, promise] : m_pending_void_requests)
        WebIDL::reject_promise(relevant_settings_object(), *promise, WebIDL::OperationError::create("WebRTC helper disconnected"_utf16));
    for (auto& [_, promise] : m_pending_description_requests)
        WebIDL::reject_promise(relevant_settings_object(), *promise, WebIDL::OperationError::create("WebRTC helper disconnected"_utf16));
    m_pending_void_requests.clear();
    m_pending_description_requests.clear();
    m_pending_description_payloads.clear();
    m_held_ice_events.clear();
    m_held_signaling_state.clear();
    close();
    dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::connectionstatechange));
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-close
void RTCPeerConnection::close()
{
    // When the close method is invoked, the user agent MUST run the following steps:
    // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
    // 2. close the connection with connection and the value false.
    close_the_connection_algorithm(false);
}

void RTCPeerConnection::close_for_document_destruction()
{
    close_the_connection_algorithm(true);
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-close
void RTCPeerConnection::close_the_connection_algorithm(bool disappear)
{
    // The close the connection algorithm given a connection and a disappear boolean, is as follows:
    // 1. If connection.[[IsClosed]] is true, abort these steps.
    if (m_is_closed)
        return;
    // 2.Set connection.[[IsClosed]] to true.
    m_is_closed = true;
    // 3. Set connection.[[SignalingState]] to "closed". This does not fire any event.
    m_signaling_state = Bindings::RTCSignalingState::Closed;
    // 4. Let transceivers be the result of executing the CollectTransceivers algorithm...
    auto transceivers = collect_transceivers();
    // 4... For every RTCRtpTransceiver transceiver in transceivers, run the following steps:
    for (auto& transceiver : transceivers) {
        // 4.1. If transceiver.[[Stopped]] is true, abort these sub steps.
        if (transceiver->is_stopped())
            continue;
        // 4.2. Stop the RTCRtpTransceiver with transceiver and disappear.
        transceiver->stop(disappear);
    }
    auto& agent = WebRTCAgent::the();
    if (auto* client = agent.existing_client())
        client->async_close_peer_connection(m_pc_id);
    for (auto& [id, channel] : m_data_channels_by_id) {
        channel->set_ready_state(Bindings::RTCDataChannelState::Closed);
        agent.unregister_data_channel(id);
    }
    m_outgoing_audio_pipelines.clear();
    for (auto sender_id : m_outgoing_video.keys())
        stop_outgoing_video_for_sender(sender_id);
    m_sender_video_codecs.clear();
    m_last_operation = nullptr;
    m_pending_void_requests.clear();
    m_pending_description_requests.clear();
    m_pending_description_payloads.clear();
    m_held_ice_events.clear();
    m_held_signaling_state.clear();
    m_receiver_audio_decoders.clear();
    m_received_video.clear();
    m_script_transforms_writing_to_receiver.clear();
    m_receiver_audio_ssrcs.clear();
    m_states_of_unknown_transceivers.clear();
    agent.unregister_peer_connection(m_pc_id);
    // 6. If connection.[[SctpTransport]] is not null...
    if (m_sctp) {
        // TODO: 6. ...tear down the underlying SCTP association by sending an SCTP ABORT chunk and set the [[SctpTransportState]] to "closed".
    }
    // TODO: 7. Set the [[DtlsTransportState]] slot of each of connection's RTCDtlsTransports to "closed".
    // TODO: 8. Destroy connection's ICE Agent, abruptly ending any active ICE processing and releasing any relevant resources (e.g. TURN permissions).
    // TODO: 9. Set the [[IceTransportState]] slot of each of connection's RTCIceTransports to "closed".
    // 10. Set connection.[[IceConnectionState]] to "closed". This does not fire any event.
    m_ice_connection_state = Bindings::RTCIceConnectionState::Closed;
    // 11. Set connection.[[ConnectionState]] to "closed". This does not fire any event.
    m_connection_state = Bindings::RTCPeerConnectionState::Closed;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-createoffer
GC::Ref<WebIDL::Promise> RTCPeerConnection::create_offer(RTCOfferOptions const& options)
{
    return chain_operation(GC::create_function(heap(), GC::captures(*this, options), [](auto& self, auto& options) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
        return self.create_offer_impl(options);
    }));
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::create_offer_impl(RTCOfferOptions const& options)
{
    // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
    auto& settings_object = relevant_settings_object();
    // 2. If connection.[[IsClosed]] is true, return a promise rejected with a newly created InvalidStateError.
    if (m_is_closed) {
        auto promise = WebIDL::create_promise_for(settings_object);
        WebIDL::reject_promise(relevant_settings_object(), promise, WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
        return promise;
    }
    // FIXME: 3. Return the result of chaining the result of creating an offer with connection to connection's operations chain.
    m_restart_ice |= options.ice_restart;
    return create_an_offer();
}

// https://www.w3.org/TR/webrtc/#create-an-offer
GC::Ref<WebIDL::Promise> RTCPeerConnection::create_an_offer()
{
    auto& settings_object = relevant_settings_object();
    // 1. If connection.[[SignalingState]] is neither "stable" nor "have-local-offer", return a promise rejected with a newly created InvalidStateError.
    if (m_signaling_state != Bindings::RTCSignalingState::Stable && m_signaling_state != Bindings::RTCSignalingState::HaveLocalOffer) {
        auto rejected = WebIDL::create_promise_for(settings_object);
        WebIDL::reject_promise(relevant_settings_object(), rejected, WebIDL::InvalidStateError::create("RTCPeerConnection is not in a state to create an offer"_utf16));
        return rejected;
    }
    // 2. Let p be a new promise.
    auto p = WebIDL::create_promise_for(settings_object);
    // 3. In parallel, begin the in-parallel steps to create an offer given connection and p.
    //    Service-side equivalents (in parallel + the final-step queued task) are run by the rust
    //    WebRTCClient; result arrives via on_create_offer_result.
    auto& agent = WebRTCAgent::the();
    auto request_id = agent.next_request_id();
    m_pending_description_requests.set(request_id, p);
    if (auto* client = agent.client())
        client->async_create_offer(m_pc_id, request_id, m_restart_ice);
    // 4. Return p.
    return p;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-createanswer
GC::Ref<WebIDL::Promise> RTCPeerConnection::create_answer()
{
    return chain_operation(GC::create_function(heap(), GC::captures(*this), [](auto& self) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
        return self.create_answer_impl();
    }));
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::create_answer_impl()
{
    auto& settings_object = relevant_settings_object();
    // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
    // 2. If connection.[[IsClosed]] is true, return a promise rejected with a newly created InvalidStateError.
    if (m_is_closed) {
        auto rejected = WebIDL::create_promise_for(settings_object);
        WebIDL::reject_promise(relevant_settings_object(), rejected, WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
        return rejected;
    }
    // FIXME: 3. Return the result of chaining the result of creating an answer with connection to connection's operations chain.
    return create_an_answer();
}

// https://www.w3.org/TR/webrtc/#create-an-answer
GC::Ref<WebIDL::Promise> RTCPeerConnection::create_an_answer()
{
    auto& settings_object = relevant_settings_object();
    // 1. If connection.[[SignalingState]] is neither "have-remote-offer" nor "have-local-pranswer", return a promise rejected with a newly created InvalidStateError.
    if (m_signaling_state != Bindings::RTCSignalingState::HaveRemoteOffer && m_signaling_state != Bindings::RTCSignalingState::HaveLocalPranswer) {
        auto rejected = WebIDL::create_promise_for(settings_object);
        WebIDL::reject_promise(relevant_settings_object(), rejected, WebIDL::InvalidStateError::create("RTCPeerConnection is not in a state to create an answer"_utf16));
        return rejected;
    }
    // 2. Let p be a new promise.
    auto p = WebIDL::create_promise_for(settings_object);
    // 3. In parallel, begin the in-parallel steps to create an answer given connection and p.
    //    Service-side equivalents (in parallel + the final-step queued task) are run by the rust
    //    WebRTCClient; result arrives via on_create_answer_result.
    auto& agent = WebRTCAgent::the();
    auto request_id = agent.next_request_id();
    m_pending_description_requests.set(request_id, p);
    if (auto* client = agent.client())
        client->async_create_answer(m_pc_id, request_id);
    // 4. Return p.
    return p;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-setlocaldescription
GC::Ref<WebIDL::Promise> RTCPeerConnection::set_local_description(RTCLocalSessionDescriptionInit const& description)
{
    m_set_local_description_was_called = true;
    return chain_operation(GC::create_function(heap(), GC::captures(*this, description), [](auto& self, auto& description) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
        return self.set_local_description_impl(description);
    }));
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::set_local_description_impl(RTCLocalSessionDescriptionInit const& description)
{
    if (m_is_closed)
        return WebIDL::create_rejected_promise_for(relevant_settings_object(), WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
    // 1. Let description be the method's first argument.
    // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
    // 3. Let sdp be description.sdp.
    auto sdp = description.sdp;
    // FIXME: 4. Return the result of chaining the following steps to connection's operations chain:
    // 4.1. Let type be description.type if present, or "offer" if not present and connection.[[SignalingState]] is either "stable", "have-local-offer", or "have-remote-pranswer"; otherwise "answer".
    Bindings::RTCSdpType type;
    if (description.type.has_value()) {
        type = *description.type;
    } else if (m_signaling_state == Bindings::RTCSignalingState::Stable
        || m_signaling_state == Bindings::RTCSignalingState::HaveLocalOffer
        || m_signaling_state == Bindings::RTCSignalingState::HaveRemotePranswer) {
        type = Bindings::RTCSdpType::Offer;
    } else {
        type = Bindings::RTCSdpType::Answer;
    }
    // 4.2. If type is "offer", and sdp is not the empty string and not equal to connection.[[LastCreatedOffer]], then return a promise rejected with a newly created InvalidModificationError and abort these steps.
    // 4.3. If type is "answer" or "pranswer", and sdp is not the empty string and not equal to connection.[[LastCreatedAnswer]], then return a promise rejected with a newly created InvalidModificationError and abort these steps.
    // AD-HOC: Like other engines, accept and expose modified local descriptions. Google Meet relies on this
    //         to add simulcast streams and header extensions.
    // FIXME: The modifications have no effect on what is sent and received, since the backend only applies the
    //        description that it created.
    if (sdp.is_empty() && type != Bindings::RTCSdpType::Rollback) {
        auto generated = type == Bindings::RTCSdpType::Offer ? create_an_offer() : create_an_answer();
        // NB: Rust reads the sdp of the generated offer or answer for the steps.
        return *web_rust_rtc_peer_connection_react_to_generated_description(generated, GC::create_function(heap(), GC::captures(*this, type), [](auto& self, auto& type, Utf16String generated_sdp) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
            if (self.m_is_closed)
                return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
            return self.set_a_local_description(type, generated_sdp);
        }).ptr());
    }
    // 4.6. Return the result of setting the local session description indicated by {type, sdp}.
    return set_a_local_description(type, sdp);
}

// Log modifications ignored by the backend to help diagnose media mismatches.
static void report_modifications_of_local_description(Bindings::RTCSdpType type, Utf16String const& created, Utf16String const& modified)
{
    static constexpr size_t MAX_LINES_REPORTED = 16;

    auto created_utf8 = created.to_well_formed_utf8();
    auto modified_utf8 = modified.to_well_formed_utf8();
    auto lines_of = [](String const& sdp) {
        Vector<StringView> lines;
        sdp.bytes_as_string_view().for_each_split_view('\n', SplitBehavior::Nothing, [&](StringView line) {
            line = line.trim_whitespace();
            if (!line.is_empty())
                lines.append(line);
        });
        return lines;
    };
    // Ignore line reordering.
    auto lines_missing_from = [&](Vector<StringView> const& lines, Vector<StringView> const& other_lines) {
        HashMap<StringView, size_t> remaining;
        for (auto line : other_lines)
            remaining.ensure(line, [] { return 0; })++;
        Vector<StringView> missing;
        for (auto line : lines) {
            auto count = remaining.get(line);
            if (count.has_value() && *count > 0)
                remaining.set(line, *count - 1);
            else
                missing.append(line);
        }
        return missing;
    };
    auto created_lines = lines_of(created_utf8);
    auto modified_lines = lines_of(modified_utf8);
    auto added = lines_missing_from(modified_lines, created_lines);
    auto removed = lines_missing_from(created_lines, modified_lines);

    dbgln("RTCPeerConnection: The page set a local {} that it has modified, which has no effect on what is sent and received ({} lines added, {} removed)", idl_enum_to_string(type), added.size(), removed.size());
    auto report = [](char sign, Vector<StringView> const& lines) {
        for (auto line : lines.span().trim(MAX_LINES_REPORTED))
            dbgln("  {} {}", sign, line);
        if (lines.size() > MAX_LINES_REPORTED)
            dbgln("  {} ... and {} more", sign, lines.size() - MAX_LINES_REPORTED);
    };
    report('+', added);
    report('-', removed);
}

// FIXME: https://www.w3.org/TR/webrtc/#set-the-rtcsessiondescription (set the local session description)
GC::Ref<WebIDL::Promise> RTCPeerConnection::set_a_local_description(Bindings::RTCSdpType type, Utf16String const& sdp)
{
    auto& settings_object = relevant_settings_object();
    auto p = WebIDL::create_promise_for(settings_object);
    auto& agent = WebRTCAgent::the();
    auto request_id = agent.next_request_id();
    m_pending_void_requests.set(request_id, p);
    m_pending_description_payloads.set(request_id, PendingDescription { type, sdp, true });
    // The backend requires its last created description, so it only checks that a modified one is well-formed.
    auto const& last_created = type == Bindings::RTCSdpType::Offer ? m_last_created_offer : m_last_created_answer;
    auto is_modified = type != Bindings::RTCSdpType::Rollback && sdp != last_created;
    if (is_modified)
        report_modifications_of_local_description(type, last_created, sdp);
    if (auto* client = agent.client())
        client->async_set_local_description(m_pc_id, request_id, idl_enum_to_string(type).to_well_formed_utf8(), sdp.to_well_formed_utf8(), is_modified);
    return p;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-setremotedescription
GC::Ref<WebIDL::Promise> RTCPeerConnection::set_remote_description(RTCSessionDescriptionInit const& description)
{
    return chain_operation(GC::create_function(heap(), GC::captures(*this, description), [](auto& self, auto& description) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
        return self.set_remote_description_impl(description);
    }));
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::set_remote_description_impl(RTCSessionDescriptionInit const& description)
{
    if (m_is_closed)
        return WebIDL::create_rejected_promise_for(relevant_settings_object(), WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
    // 1. Let description be the method's first argument.
    // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
    // FIXME: 3. Return the result of chaining the following steps to connection's operations chain:
    // FIXME: 3.1. If description.type is "offer" and is invalid for the current connection.[[SignalingState]] as described in [RFC9429] (section 5.5. and section 5.6.), then run the following sub steps:
    //   FIXME: 3.1.1. Let p be the result of setting the local session description indicated by {type: "rollback"}.
    //   FIXME: 3.1.2. Return the result of reacting to p with a fulfillment step that sets the remote session description description, and abort these steps.
    // 3.2. Return the result of setting the remote session description description.
    return set_a_remote_description(description);
}

// FIXME: https://www.w3.org/TR/webrtc/#set-description (set the remote session description)
GC::Ref<WebIDL::Promise> RTCPeerConnection::set_a_remote_description(RTCSessionDescriptionInit const& description)
{
    auto& settings_object = relevant_settings_object();
    auto p = WebIDL::create_promise_for(settings_object);
    auto& agent = WebRTCAgent::the();
    auto request_id = agent.next_request_id();
    m_pending_void_requests.set(request_id, p);
    m_pending_description_payloads.set(request_id, PendingDescription { description.type, description.sdp, false });
    if (auto* client = agent.client())
        client->async_set_remote_description(m_pc_id, request_id, idl_enum_to_string(description.type).to_well_formed_utf8(), description.sdp.to_well_formed_utf8());
    return p;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-localdescription
GC::Ptr<RTCSessionDescription> RTCPeerConnection::local_description() const
{
    // The localDescription attribute MUST return [[PendingLocalDescription]] if not null and otherwise [[CurrentLocalDescription]].
    if (m_pending_local_description)
        return m_pending_local_description;
    return m_current_local_description;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-remotedescription
GC::Ptr<RTCSessionDescription> RTCPeerConnection::remote_description() const
{
    // The remoteDescription attribute MUST return [[PendingRemoteDescription]] if not null and otherwise [[CurrentRemoteDescription]].
    if (m_pending_remote_description)
        return m_pending_remote_description;
    return m_current_remote_description;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-getreceivers
GC::RootVector<GC::Ref<RTCRtpReceiver>> RTCPeerConnection::get_receivers() const
{
    // 1. Let transceivers be the result of executing the CollectTransceivers algorithm.
    auto transceivers = collect_transceivers();
    // 2. Let receivers be a new empty sequence.
    GC::RootVector<GC::Ref<RTCRtpReceiver>> receivers;
    // 3. For each transceiver in transceivers,
    for (auto& transceiver : transceivers) {
        // 3.1. If transceiver.[[Stopped]] is false, add transceiver.[[Receiver]] to receivers.
        if (!transceiver->is_stopped())
            receivers.append(transceiver->receiver());
    }
    // 4. Return receivers.
    return receivers;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-addicecandidate
GC::Ref<WebIDL::Promise> RTCPeerConnection::add_ice_candidate(RTCIceCandidateInit const& candidate)
{
    return chain_operation(GC::create_function(heap(), GC::captures(*this, candidate), [](auto& self, auto& candidate) -> WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> {
        return self.add_ice_candidate_impl(candidate);
    }));
}

GC::Ref<WebIDL::Promise> RTCPeerConnection::add_ice_candidate_impl(RTCIceCandidateInit const& candidate)
{
    if (m_is_closed)
        return WebIDL::create_rejected_promise_for(relevant_settings_object(), WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16));
    auto& settings_object = relevant_settings_object();
    // 1. Let candidate be the method's argument.
    // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
    // 3. If candidate.candidate is not an empty string and both candidate.sdpMid and candidate.sdpMLineIndex are null, return a promise rejected with a newly created TypeError.
    if (!candidate.candidate.is_empty() && !candidate.sdp_mid.has_value() && !candidate.sdp_m_line_index.has_value()) {
        auto rejected = WebIDL::create_promise_for(settings_object);
        WebIDL::reject_promise(rejected, WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "addIceCandidate: sdpMid and sdpMLineIndex are both null"_utf16 });
        return rejected;
    }
    // FIXME: 4. Return the result of chaining the following steps to connection's operations chain:
    auto p = WebIDL::create_promise_for(settings_object);
    if (!remote_description()) {
        WebIDL::reject_promise(relevant_settings_object(), p, WebIDL::InvalidStateError::create("Remote description is not set"_utf16));
        return p;
    }
    // FIXME: 4.2. If candidate.sdpMid is not null, run the following steps:
    //   FIXME: 4.2.1. If candidate.sdpMid is not equal to the mid of any media description in remoteDescription, return a promise rejected with a newly created OperationError.
    // FIXME: 4.3. Else, if candidate.sdpMLineIndex is not null, run the following steps:
    //   FIXME: 4.3.1. If candidate.sdpMLineIndex is equal to or larger than the number of media descriptions in remoteDescription, return a promise rejected with a newly created OperationError.
    // FIXME: 4.4. If either candidate.sdpMid or candidate.sdpMLineIndex indicate a media description in remoteDescription whose associated transceiver is stopped, return a promise resolved with undefined.
    // FIXME: 4.5. If candidate.usernameFragment is not null, and is not equal to any username fragment present in the corresponding media description of an applied remote description, return a promise rejected with a newly created OperationError.
    // 4.6. Let p be a new promise.
    // 4.7. In parallel, if the candidate is not administratively prohibited, add the ICE candidate
    //      candidate as described in [RFC9429] (section 4.1.19.). The service runs the in-parallel
    //      branch and queues the result task; it lands here via on_add_ice_candidate_result.
    auto& agent = WebRTCAgent::the();
    auto request_id = agent.next_request_id();
    m_pending_void_requests.set(request_id, p);
    if (auto* client = agent.client()) {
        client->async_add_ice_candidate(
            m_pc_id,
            request_id,
            candidate.candidate.to_well_formed_utf8(),
            candidate.sdp_mid.map([](Utf16String const& v) { return v.to_well_formed_utf8(); }),
            candidate.sdp_m_line_index.map([](u16 v) { return static_cast<u32>(v); }),
            candidate.username_fragment.map([](Utf16String const& v) { return v.to_well_formed_utf8(); }));
    }
    // 4.8. Return p.
    return p;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-addtrack
WebIDL::ExceptionOr<GC::Ref<RTCRtpSender>> RTCPeerConnection::add_track(GC::Ref<MediaCapture::MediaStreamTrack> track, GC::RootVector<GC::Ref<MediaCapture::MediaStream>> const& streams)
{
    // 1. Let connection be the RTCPeerConnection object on which this method was invoked.
    // 2. Let track be the MediaStreamTrack object indicated by the method's first argument.
    // 3. Let kind be track.kind.
    auto kind = track->track_kind();
    // 4. Let streams be a list of MediaStream objects constructed from the method's remaining arguments, or an empty list if the method was called with a single argument.
    // 5. If connection.[[IsClosed]] is true, throw an InvalidStateError.
    if (m_is_closed)
        return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
    // 6. Let senders be the result of executing the CollectSenders algorithm. If an RTCRtpSender for track already exists in senders, throw an InvalidAccessError.
    auto senders = collect_senders();
    for (auto const& existing : senders) {
        if (existing->track() == track)
            return WebIDL::InvalidAccessError::create("RTCRtpSender for track already exists"_utf16);
    }
    // 7. ...if any RTCRtpSender object in senders matches all the following criteria, let sender be that object, or null otherwise:
    //    - The sender's track is null.
    //    - The transceiver kind of the RTCRtpTransceiver, associated with the sender, matches kind.
    //    - The [[Stopping]] slot of the RTCRtpTransceiver associated with the sender is false.
    //    - The sender has never been used to send. More precisely, the [[CurrentDirection]] slot of the RTCRtpTransceiver associated with the sender has never had a value of "sendrecv" or "sendonly".
    GC::Ptr<RTCRtpSender> sender;
    GC::Ptr<RTCRtpTransceiver> matching_transceiver;
    for (auto& transceiver : m_transceivers) {
        if (transceiver->sender()->track() != nullptr)
            continue;
        if (transceiver->kind() != kind)
            continue;
        if (transceiver->is_stopping())
            continue;
        // FIXME: track [[CurrentDirection]] history; for now we approximate by checking the current value.
        auto current = transceiver->current_direction();
        if (current.has_value() && (*current == Bindings::RTCRtpTransceiverDirection::Sendrecv || *current == Bindings::RTCRtpTransceiverDirection::Sendonly))
            continue;
        sender = transceiver->sender();
        matching_transceiver = transceiver;
        break;
    }
    // 8. If sender is not null, run the following steps to use that sender:
    if (sender) {
        // 8.1. Set sender.[[SenderTrack]] to track.
        sender->set_track(track);
        // 8.2. Set sender.[[AssociatedMediaStreamIds]] to an empty set.
        Vector<Utf16String> ids;
        // 8.3. For each stream in streams, add stream.id to [[AssociatedMediaStreamIds]] if it's not already there.
        for (auto const& stream : streams) {
            auto id = stream->id();
            if (!ids.contains_slow(id))
                ids.append(move(id));
        }
        sender->set_associated_media_stream_ids(move(ids));
        // 8.4. Let transceiver be the RTCRtpTransceiver associated with sender.
        // 8.5. If transceiver.[[Direction]] is "recvonly", set transceiver.[[Direction]] to "sendrecv".
        if (matching_transceiver->direction() == Bindings::RTCRtpTransceiverDirection::Recvonly)
            matching_transceiver->set_direction(Bindings::RTCRtpTransceiverDirection::Sendrecv);
        // 8.6. If transceiver.[[Direction]] is "inactive", set transceiver.[[Direction]] to "sendonly".
        else if (matching_transceiver->direction() == Bindings::RTCRtpTransceiverDirection::Inactive)
            matching_transceiver->set_direction(Bindings::RTCRtpTransceiverDirection::Sendonly);
    }
    auto& agent = WebRTCAgent::the();
    // 9. If sender is null, run the following steps:
    if (!sender) {
        auto sender_id = agent.next_sender_id();
        auto sender_ssrc = agent.next_ssrc();
        // FIXME: 9.1. Create an RTCRtpSender with track, kind and streams, and let sender be the result.
        sender = RTCRtpSender::create(*this, sender_id, sender_ssrc);
        sender->set_track(track);
        Vector<Utf16String> ids;
        for (auto const& stream : streams) {
            auto id = stream->id();
            if (!ids.contains_slow(id))
                ids.append(move(id));
        }
        sender->set_associated_media_stream_ids(move(ids));
        // 9.2. Create an RTCRtpReceiver with kind, and let receiver be the result.
        auto receiver = RTCRtpReceiver::create(kind);
        // FIXME: 9.3. Create an RTCRtpTransceiver with sender, receiver and an RTCRtpTransceiverDirection value of "sendrecv", and let transceiver be the result.
        auto transceiver = RTCRtpTransceiver::create(*this, *sender, receiver, Bindings::RTCRtpTransceiverDirection::Sendrecv, kind);
        transceiver->set_transceiver_id(sender_id);
        // 9.4. Add transceiver to connection's set of transceivers.
        m_transceivers.append(transceiver);
    }
    // FIXME: 10. A track could have contents that are inaccessible to the application. ... Silence (audio), black frames (video) or equivalently absent content is sent in place of track content.
    // 11. Update the negotiation-needed flag for connection.
    update_negotiation_needed_flag();
    // 12. Return sender.
    return GC::Ref { *sender };
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-addtransceiver
WebIDL::ExceptionOr<GC::Ref<RTCRtpTransceiver>> RTCPeerConnection::add_transceiver(Variant<GC::Ref<MediaCapture::MediaStreamTrack>, Utf16String> const& track_or_kind, RTCRtpTransceiverInit const& init)
{
    // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
    // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
    if (m_is_closed)
        return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
    // 3. Let init be the method's second argument.
    // 4. Let trackOrKind be the method's first argument.
    // 5. If trackOrKind is a kind, then let kind be trackOrKind, and let track be null.
    //    Otherwise, let kind be trackOrKind.kind and let track be trackOrKind.
    GC::Ptr<MediaCapture::MediaStreamTrack> track;
    Bindings::MediaStreamTrackKind kind;
    if (track_or_kind.has<Utf16String>()) {
        auto const& kind_string = track_or_kind.get<Utf16String>();
        // 6. If kind is not equal to "audio" or "video", throw a TypeError.
        if (kind_string == "audio"sv) {
            kind = Bindings::MediaStreamTrackKind::Audio;
        } else if (kind_string == "video"sv) {
            kind = Bindings::MediaStreamTrackKind::Video;
        } else {
            return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "addTransceiver: kind must be \"audio\" or \"video\""_utf16 };
        }
    } else {
        track = *track_or_kind.get<GC::Ref<MediaCapture::MediaStreamTrack>>();
        kind = track->track_kind();
    }
    // FIXME: 7. Verify that each value in init.sendEncodings conforms to the set of "RTCRtpEncodingParameters dictionary" requirements provided in the send encodings parameters section. If one of the values does not meet these requirements, throw a RangeError.
    // FIXME: 8. ...remaining sendEncodings normalization steps from the spec.
    // FIXME: 9. Let sendEncodings be the value of init.sendEncodings.
    // 10. Let direction be the value of init.direction.
    auto direction = init.direction;
    // 11. Create an RTCRtpSender, sender, from track, kind, init.streams, and sendEncodings.
    auto sender_id_for_new_sender = WebRTCAgent::the().next_sender_id();
    auto sender_ssrc_for_new_sender = WebRTCAgent::the().next_ssrc();
    auto sender = RTCRtpSender::create(*this, sender_id_for_new_sender, sender_ssrc_for_new_sender);
    Vector<Utf16String> stream_ids;
    for (auto const& stream : init.streams) {
        auto id = stream->id();
        if (!stream_ids.contains_slow(id))
            stream_ids.append(move(id));
    }
    sender->set_associated_media_stream_ids(move(stream_ids));
    // 12. Create an RTCRtpReceiver, receiver, from kind.
    auto receiver = RTCRtpReceiver::create(kind);
    // 13. Create an RTCRtpTransceiver, transceiver, from sender, receiver, and direction.
    auto transceiver = RTCRtpTransceiver::create(*this, sender, receiver, direction, kind);
    // 14. Add transceiver to connection's set of transceivers.
    m_transceivers.append(transceiver);
    auto& agent = WebRTCAgent::the();
    auto transceiver_id = sender_id_for_new_sender;
    transceiver->set_transceiver_id(transceiver_id);
    if (auto* client = agent.client()) {
        client->async_add_transceiver(
            m_pc_id,
            transceiver_id,
            kind == Bindings::MediaStreamTrackKind::Audio ? "audio"_string : "video"_string,
            idl_enum_to_string(direction).to_well_formed_utf8());
    }
    sender->set_track(track);
    // 15. Update the negotiation-needed flag for connection.
    update_negotiation_needed_flag();
    // 16. Return transceiver.
    return transceiver;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-getsenders (CollectSenders)
GC::RootVector<GC::Ref<RTCRtpSender>> RTCPeerConnection::collect_senders() const
{
    // 1. Let transceivers be the result of executing the CollectTransceivers algorithm.
    auto transceivers = collect_transceivers();
    // 2. Let senders be a new empty sequence.
    GC::RootVector<GC::Ref<RTCRtpSender>> senders;
    // 3. For each transceiver in transceivers,
    for (auto& transceiver : transceivers) {
        // 3.1. If transceiver.[[Stopped]] is false, add transceiver.[[Sender]] to senders.
        if (!transceiver->is_stopped())
            senders.append(transceiver->sender());
    }
    // 4. Return senders.
    return senders;
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-createdatachannel
WebIDL::ExceptionOr<GC::Ref<RTCDataChannel>> RTCPeerConnection::create_data_channel(Utf16String const& label, RTCDataChannelInit const& options)
{
    // 1. Let connection be the RTCPeerConnection object on which the method is invoked.
    // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
    if (m_is_closed)
        return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
    // 3. Create an RTCDataChannel, channel.
    // NB: The channel is created with the slots that the steps below initialize, once they have checked them.
    // 4. Initialize channel.[[DataChannelLabel]] to the value of the first argument.
    // 5. If the UTF-8 representation of [[DataChannelLabel]] is longer than 65535 bytes, throw a TypeError.
    auto label_utf8 = label.to_well_formed_utf8();
    if (label_utf8.bytes().size() > 65535)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "RTCDataChannel label exceeds 65535 bytes"_utf16 };
    // 6. Let options be the second argument.
    // 7. Initialize channel.[[MaxPacketLifeTime]] to option.maxPacketLifeTime, if present, otherwise null.
    // 8. Initialize channel.[[MaxRetransmits]] to option.maxRetransmits, if present, otherwise null.
    // 9. Initialize channel.[[Ordered]] to option.ordered.
    // 10. Initialize channel.[[DataChannelProtocol]] to option.protocol.
    // 11. If the UTF-8 representation of [[DataChannelProtocol]] is longer than 65535 bytes, throw a TypeError.
    auto protocol_utf8 = options.protocol.to_well_formed_utf8();
    if (protocol_utf8.bytes().size() > 65535)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "RTCDataChannel protocol exceeds 65535 bytes"_utf16 };
    // 12. Initialize channel.[[Negotiated]] to option.negotiated.
    // 13. Initialize channel.[[DataChannelId]] to the value of option.id, if it is present and [[Negotiated]] is true, otherwise null.
    Optional<u16> id;
    if (options.id.has_value() && options.negotiated)
        id = options.id;
    // 14. If [[Negotiated]] is true and [[DataChannelId]] is null, throw a TypeError.
    if (options.negotiated && !options.id.has_value())
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "RTCDataChannel: negotiated=true requires id"_utf16 };
    // 15. If both [[MaxPacketLifeTime]] and [[MaxRetransmits]] attributes are set (not null), throw a TypeError.
    if (options.max_packet_life_time.has_value() && options.max_retransmits.has_value())
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "RTCDataChannel: maxPacketLifeTime and maxRetransmits are mutually exclusive"_utf16 };
    // FIXME: 16. If a setting, either [[MaxPacketLifeTime]] or [[MaxRetransmits]], has been set to indicate unreliable mode, and that value exceeds the maximum value supported by the user agent, the value MUST be set to the user agents maximum value.
    // 17. If [[DataChannelId]] is equal to 65535, which is greater than the maximum allowed ID of 65534 but still qualifies as an unsigned short, throw a TypeError.
    if (options.id.has_value() && *options.id == 65535)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "RTCDataChannel id 65535 is reserved"_utf16 };
    // FIXME: 18. If the [[DataChannelId]] slot is null (due to no ID being passed into createDataChannel, or [[Negotiated]] being false), and the DTLS role of the SCTP transport has already been negotiated, then initialize [[DataChannelId]] to a value generated by the user agent, according to [RFC8832], and skip to the next step. If no available ID could be generated, or if the value of the [[DataChannelId]] slot is being used by an existing RTCDataChannel, throw an OperationError exception.
    // FIXME: 19. Let transport be connection.[[SctpTransport]]. If the [[DataChannelId]] slot is not null, transport is in the "connected" state and [[DataChannelId]] is greater or equal to transport.[[MaxChannels]], throw an OperationError.
    auto& agent = WebRTCAgent::the();
    auto channel_id = agent.next_channel_id();
    auto channel = RTCDataChannel::create(relevant_settings_object(), channel_id, label, options.ordered, options.max_packet_life_time, options.max_retransmits, options.protocol, options.negotiated, id, Bindings::RTCDataChannelState::Connecting);
    // 20. If channel is the first RTCDataChannel created on connection, update the negotiation-needed flag for connection.
    if (m_data_channels.is_empty())
        update_negotiation_needed_flag();
    // 21. Append channel to connection.[[DataChannels]].
    m_data_channels.append(channel);
    // 22. Return channel and continue the following steps in parallel.
    // 23. Create channel's associated underlying data transport and configure it according to the relevant properties of channel.
    m_data_channels_by_id.set(channel_id, channel);
    agent.register_data_channel(channel_id, channel);
    if (auto* client = agent.client()) {
        client->async_add_data_channel(
            m_pc_id,
            channel_id,
            label_utf8,
            options.ordered,
            options.max_packet_life_time,
            options.max_retransmits,
            protocol_utf8,
            options.negotiated,
            options.id);
    }
    return channel;
}

// https://www.w3.org/TR/webrtc/#collect-transceivers
GC::RootVector<GC::Ref<RTCRtpTransceiver>> RTCPeerConnection::collect_transceivers() const
{
    // 1. Let transceivers be a new sequence consisting of all RTCRtpTransceiver objects in this RTCPeerConnection object's set of transceivers, in insertion order.
    // 2. Return transceivers.
    return GC::RootVector { m_transceivers.span() };
}

// FIXME: https://www.w3.org/TR/webrtc/#update-the-negotiation-needed-flag
void RTCPeerConnection::restart_ice()
{
    // FIXME: An offer created after restartIce() and before there is a local description fails with an OperationError,
    //        as the WebRTC process has no ICE agent to restart yet.
    if (m_is_closed)
        return;
    m_restart_ice = true;
    update_negotiation_needed_flag();
}

void RTCPeerConnection::update_negotiation_needed_flag()
{
    HTML::queue_a_task(HTML::Task::Source::Networking, nullptr, nullptr, GC::create_function(heap(), GC::captures(*this), [](auto& self) {
        if (!self.m_is_closed && self.m_signaling_state == Bindings::RTCSignalingState::Stable)
            self.on_negotiation_needed_received();
    }));
}

// https://www.w3.org/TR/webrtc/#dom-rtcpeerconnection-getstats
GC::Ref<WebIDL::Promise> RTCPeerConnection::get_stats(GC::Ptr<MediaCapture::MediaStreamTrack> selector)
{
    auto promise = WebIDL::create_promise_for(relevant_settings_object());
    if (selector) {
        // The backend currently returns connection-wide reports. Do not silently
        // return unrelated statistics when a caller requests a particular track.
        WebIDL::reject_promise(relevant_settings_object(), promise, WebIDL::NotSupportedError::create("Track-scoped RTC statistics are not supported"_utf16));
        return promise;
    }
    auto* client = WebRTCAgent::the().existing_client();
    if (!client || m_is_closed) {
        [[maybe_unused]] auto resolved = web_rust_rtc_stats_report_resolve_promise(promise, "{}"sv.bytes());
        VERIFY(resolved);
        return promise;
    }
    auto request_id = WebRTCAgent::the().next_request_id();
    m_pending_description_requests.set(request_id, promise);
    client->async_get_stats(m_pc_id, request_id);
    return promise;
}

void RTCPeerConnection::on_stats_received(u64 request_id, String reports, String error)
{
    auto pending = m_pending_description_requests.take(request_id);
    if (!pending.has_value())
        return;
    auto& settings_object = relevant_settings_object();
    HTML::TemporaryExecutionContext context(settings_object);
    if (!error.is_empty()) {
        WebIDL::reject_promise(relevant_settings_object(), **pending, WebIDL::OperationError::create(Utf16String::from_utf8(error)));
        return;
    }
    auto completed_reports = with_decoded_video_frame_counts(reports);
    if (!web_rust_rtc_stats_report_resolve_promise(**pending, completed_reports.bytes()))
        WebIDL::reject_promise(relevant_settings_object(), **pending, WebIDL::OperationError::create("Invalid RTC statistics report"_utf16));
}

// https://w3c.github.io/webrtc-stats/#dom-rtcinboundrtpstreamstats-framesdecoded
// The backend doesn't decode video, so we count frames delivered to the receiver's track as decoded.
String RTCPeerConnection::with_decoded_video_frame_counts(String const& reports) const
{
    auto json = JsonValue::from_string(reports);
    if (json.is_error() || !json.value().is_object())
        return reports;
    auto& entries = json.value().as_object();
    Vector<String> ids;
    entries.for_each_member([&](String const& id, JsonValue const&) { ids.append(id); });
    for (auto const& id : ids) {
        auto entry = entries.get_object(id);
        if (!entry.has_value())
            continue;
        auto type = entry->get_string("type"sv);
        auto kind = entry->get_string("kind"sv);
        auto ssrc = entry->get_u32("ssrc"sv);
        if (!type.has_value() || *type != "inbound-rtp"sv || !kind.has_value() || *kind != "video"sv || !ssrc.has_value())
            continue;
        auto delivered = m_delivered_video_frames.get(*ssrc).value_or({});
        entry->set("framesDecoded"sv, JsonValue { delivered.frames });
        entry->set("keyFramesDecoded"sv, JsonValue { delivered.key_frames });
    }
    return entries.serialized();
}

static Optional<Bindings::RTCSignalingState> parse_signaling_state(StringView s)
{
    if (s == "stable"sv)
        return Bindings::RTCSignalingState::Stable;
    if (s == "have-local-offer"sv || s == "havelocaloffer"sv)
        return Bindings::RTCSignalingState::HaveLocalOffer;
    if (s == "have-remote-offer"sv || s == "haveremoteoffer"sv)
        return Bindings::RTCSignalingState::HaveRemoteOffer;
    if (s == "have-local-pranswer"sv || s == "havelocalpranswer"sv)
        return Bindings::RTCSignalingState::HaveLocalPranswer;
    if (s == "have-remote-pranswer"sv || s == "haveremotepranswer"sv)
        return Bindings::RTCSignalingState::HaveRemotePranswer;
    if (s == "closed"sv)
        return Bindings::RTCSignalingState::Closed;
    return {};
}

static Optional<Bindings::RTCPeerConnectionState> parse_connection_state(StringView s)
{
    if (s == "new"sv)
        return Bindings::RTCPeerConnectionState::New;
    if (s == "connecting"sv)
        return Bindings::RTCPeerConnectionState::Connecting;
    if (s == "connected"sv)
        return Bindings::RTCPeerConnectionState::Connected;
    if (s == "disconnected"sv)
        return Bindings::RTCPeerConnectionState::Disconnected;
    if (s == "failed"sv)
        return Bindings::RTCPeerConnectionState::Failed;
    if (s == "closed"sv)
        return Bindings::RTCPeerConnectionState::Closed;
    return {};
}

static Optional<Bindings::RTCIceGatheringState> parse_ice_gathering(StringView s)
{
    if (s == "new"sv)
        return Bindings::RTCIceGatheringState::New;
    if (s == "gathering"sv)
        return Bindings::RTCIceGatheringState::Gathering;
    if (s == "complete"sv)
        return Bindings::RTCIceGatheringState::Complete;
    return {};
}

static Optional<Bindings::RTCIceConnectionState> parse_ice_connection(StringView s)
{
    if (s == "new"sv)
        return Bindings::RTCIceConnectionState::New;
    if (s == "checking"sv)
        return Bindings::RTCIceConnectionState::Checking;
    if (s == "connected"sv)
        return Bindings::RTCIceConnectionState::Connected;
    if (s == "completed"sv)
        return Bindings::RTCIceConnectionState::Completed;
    if (s == "disconnected"sv)
        return Bindings::RTCIceConnectionState::Disconnected;
    if (s == "failed"sv)
        return Bindings::RTCIceConnectionState::Failed;
    if (s == "closed"sv)
        return Bindings::RTCIceConnectionState::Closed;
    return {};
}

void RTCPeerConnection::on_signaling_state_event(String state)
{
    if (m_is_closed)
        return;
    auto parsed = parse_signaling_state(state);
    if (!parsed.has_value())
        return;
    // https://w3c.github.io/webrtc-pc/#set-description
    // The helper reports the state change early. Defer it so signalingstatechange handlers see the new description.
    if (!m_pending_description_payloads.is_empty()) {
        m_held_signaling_state = *parsed;
        return;
    }
    m_signaling_state = *parsed;
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::signalingstatechange));
}

void RTCPeerConnection::apply_held_signaling_state()
{
    auto state = m_held_signaling_state;
    m_held_signaling_state.clear();
    if (!state.has_value() || m_is_closed || *state == m_signaling_state)
        return;
    m_signaling_state = *state;
    dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::signalingstatechange));
}

void RTCPeerConnection::on_connection_state_event(String state)
{
    if (m_is_closed)
        return;
    if (auto parsed = parse_connection_state(state); parsed.has_value()) {
        m_connection_state = *parsed;
        // Nothing that was sent before now went anywhere, and video can only be decoded from a key frame on.
        if (m_connection_state == Bindings::RTCPeerConnectionState::Connected) {
            for (auto& [_, video] : m_outgoing_video)
                request_key_frame_for_outgoing_video(video);
        }
        HTML::TemporaryExecutionContext context(relevant_settings_object());
        dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::connectionstatechange));
    }
}

void RTCPeerConnection::on_ice_gathering_state_event(String state)
{
    if (m_is_closed)
        return;
    // Gathering starts as the local description is set; see on_ice_candidate_received().
    if (is_setting_local_description()) {
        m_held_ice_events.append([this, state = move(state)]() mutable { on_ice_gathering_state_event(move(state)); });
        return;
    }
    if (auto parsed = parse_ice_gathering(state); parsed.has_value()) {
        m_ice_gathering_state = *parsed;
        HTML::TemporaryExecutionContext context(relevant_settings_object());
        dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::icegatheringstatechange));
    }
}

void RTCPeerConnection::on_ice_connection_state_event(String state)
{
    if (m_is_closed)
        return;
    if (auto parsed = parse_ice_connection(state); parsed.has_value()) {
        m_ice_connection_state = *parsed;
        HTML::TemporaryExecutionContext context(relevant_settings_object());
        dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::iceconnectionstatechange));
    }
}

void RTCPeerConnection::on_ice_candidate_received(Optional<String> candidate, Optional<String> sdp_mid, Optional<u32> sdp_mline_index)
{
    if (m_is_closed)
        return;
    // webrtc-rs gathers while it sets the local description, so its candidates can reach us before the result. The
    // page must only see them once setLocalDescription() has resolved, or it may have nowhere to send them yet: a
    // peer without a remote description rejects them.
    // https://w3c.github.io/webrtc-pc/#dom-peerconnection-setlocaldescription
    if (is_setting_local_description()) {
        m_held_ice_events.append([this, candidate = move(candidate), sdp_mid = move(sdp_mid), sdp_mline_index]() mutable {
            on_ice_candidate_received(move(candidate), move(sdp_mid), sdp_mline_index);
        });
        return;
    }
    auto& settings_object = relevant_settings_object();
    HTML::TemporaryExecutionContext context(settings_object);
    FlatPtr candidate_string = 0;
    FlatPtr candidate_sdp_mid = 0;
    i32 candidate_sdp_m_line_index = -1;
    if (candidate.has_value()) {
        candidate_string = Utf16String::from_utf8(*candidate).into_raw();
        if (sdp_mid.has_value())
            candidate_sdp_mid = Utf16String::from_utf8(*sdp_mid).into_raw();
        if (sdp_mline_index.has_value())
            candidate_sdp_m_line_index = static_cast<u16>(*sdp_mline_index);
    }
    dispatch_event(*web_rust_rtc_peer_connection_ice_event_create(settings_object, candidate_string, candidate_sdp_mid, candidate_sdp_m_line_index));
}

void RTCPeerConnection::on_ice_candidate_error_received(Optional<String>, Optional<u16>, String, u16, String)
{
    // FIXME: dispatch an RTCPeerConnectionIceErrorEvent with the right fields.
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::icecandidateerror));
}

void RTCPeerConnection::on_negotiation_needed_received()
{
    if (m_is_closed)
        return;
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    dispatch_event(DOM::Event::create(relevant_settings_object(), HTML::EventNames::negotiationneeded));
}

namespace {

struct TrackEventInit {
    GC::Ref<RTCRtpReceiver> receiver;
    GC::Ref<MediaCapture::MediaStreamTrack> track;
    Vector<GC::Ref<MediaCapture::MediaStream>> streams;
    GC::Ref<RTCRtpTransceiver> transceiver;

    void visit_edges(GC::Cell::Visitor& visitor)
    {
        visitor.visit(receiver);
        visitor.visit(track);
        visitor.visit(streams);
        visitor.visit(transceiver);
    }
};

// Spec uses "(stream, track) pairs" in addList/removeList; alias for clarity.
struct StreamTrackPair {
    GC::Ref<MediaCapture::MediaStream> stream;
    GC::Ref<MediaCapture::MediaStreamTrack> track;

    void visit_edges(GC::Cell::Visitor& visitor)
    {
        visitor.visit(stream);
        visitor.visit(track);
    }
};

constexpr bool direction_is_receive(Bindings::RTCRtpTransceiverDirection d)
{
    return d == Bindings::RTCRtpTransceiverDirection::Sendrecv
        || d == Bindings::RTCRtpTransceiverDirection::Recvonly;
}

constexpr bool direction_is_send_only_or_inactive(Bindings::RTCRtpTransceiverDirection d)
{
    return d == Bindings::RTCRtpTransceiverDirection::Sendonly
        || d == Bindings::RTCRtpTransceiverDirection::Inactive;
}

}

// https://www.w3.org/TR/webrtc/#set-associated-remote-streams
static void set_the_associated_remote_streams(RTCPeerConnection& pc, RTCRtpReceiver& receiver,
    Vector<String> const& msids,
    GC::RootVector<StreamTrackPair>& add_list,
    GC::RootVector<StreamTrackPair>& remove_list)
{
    // 1. Let connection be the RTCPeerConnection object associated with receiver.
    auto& connection = pc;

    // 2. For each MSID in msids, unless a MediaStream object has previously been
    //    created with that id for this connection, create a MediaStream object with
    //    that id.
    // 3. Let streams be a list of the MediaStream objects created for this connection
    //    with the ids corresponding to msids.
    GC::RootVector<GC::Ref<MediaCapture::MediaStream>> streams;
    streams.ensure_capacity(msids.size());
    for (auto const& msid : msids) {
        if (auto stream = connection.find_or_create_remote_stream_for_msid(msid))
            streams.append(*stream);
    }

    // 4. Let track be receiver.[[ReceiverTrack]].
    auto track = receiver.track();

    // 5. For each stream in receiver.[[AssociatedRemoteMediaStreams]] that is not
    //    present in streams, add stream and track as a pair to removeList.
    for (auto const& previous : receiver.associated_remote_streams()) {
        bool still_associated = false;
        for (auto const& fresh : streams) {
            if (fresh.ptr() == previous.ptr()) {
                still_associated = true;
                break;
            }
        }
        if (!still_associated)
            remove_list.append({ previous, track });
    }

    // 6. For each stream in streams that is not present in
    //    receiver.[[AssociatedRemoteMediaStreams]], add stream and track as a pair
    //    to addList.
    for (auto const& fresh : streams) {
        bool was_already_associated = false;
        for (auto const& previous : receiver.associated_remote_streams()) {
            if (previous.ptr() == fresh.ptr()) {
                was_already_associated = true;
                break;
            }
        }
        if (!was_already_associated)
            add_list.append({ fresh, track });
    }

    // 7. Set receiver.[[AssociatedRemoteMediaStreams]] to streams.
    receiver.set_associated_remote_streams(streams);
}

// https://www.w3.org/TR/webrtc/#process-the-addition-of-a-remote-track
static void process_addition_of_remote_track(RTCRtpTransceiver& transceiver, GC::RootVector<TrackEventInit>& track_event_inits)
{
    // 1. Let receiver be transceiver.[[Receiver]].
    auto receiver = transceiver.receiver();
    // 2. Let track be receiver.[[ReceiverTrack]].
    auto track = receiver->track();
    // 3. Let streams be receiver.[[AssociatedRemoteMediaStreams]].
    auto streams = receiver->associated_remote_streams();
    // 4. Create a new RTCTrackEventInit dictionary with receiver, track, streams and
    //    transceiver as members and add it to trackEventInits.
    track_event_inits.append({ receiver, track, move(streams), GC::Ref { transceiver } });
}

// https://www.w3.org/TR/webrtc/#process-the-removal-of-a-remote-track
static void process_removal_of_remote_track(RTCRtpTransceiver& transceiver, GC::RootVector<GC::Ref<MediaCapture::MediaStreamTrack>>& mute_tracks)
{
    // 1. Let receiver be transceiver.[[Receiver]].
    auto receiver = transceiver.receiver();
    // 2. Let track be receiver.[[ReceiverTrack]].
    auto track = receiver->track();
    // 3. If track.muted is false, add track to muteTracks.
    if (!track->muted())
        mute_tracks.append(track);
}

// https://www.w3.org/TR/webrtc/#process-remote-tracks
static void process_remote_tracks(RTCPeerConnection& pc, RTCRtpTransceiver& transceiver,
    Bindings::RTCRtpTransceiverDirection direction, Vector<String> const& msids,
    GC::RootVector<StreamTrackPair>& add_list,
    GC::RootVector<StreamTrackPair>& remove_list,
    GC::RootVector<TrackEventInit>& track_event_inits,
    GC::RootVector<GC::Ref<MediaCapture::MediaStreamTrack>>& mute_tracks)
{
    auto add_list_size_before = add_list.size();
    // 1. Set the associated remote streams with transceiver.[[Receiver]], msids,
    //    addList, and removeList.
    set_the_associated_remote_streams(pc, transceiver.receiver(), msids, add_list, remove_list);

    auto fired = transceiver.fired_direction();
    bool fired_was_recv = fired.has_value() && direction_is_receive(fired.value());
    bool add_list_grew = add_list.size() > add_list_size_before;
    // 2. If direction is "sendrecv" or "recvonly" and transceiver.[[FiredDirection]]
    //    is neither "sendrecv" nor "recvonly", or the previous step increased the
    //    length of addList, process the addition of a remote track with transceiver
    //    and trackEventInits.
    if ((direction_is_receive(direction) && !fired_was_recv) || add_list_grew)
        process_addition_of_remote_track(transceiver, track_event_inits);

    // 3. If direction is "sendonly" or "inactive", set transceiver.[[Receptive]] to false.
    if (direction_is_send_only_or_inactive(direction))
        transceiver.set_receptive(false);

    // 4. If direction is "sendonly" or "inactive", and transceiver.[[FiredDirection]]
    //    is either "sendrecv" or "recvonly", process the removal of a remote track
    //    for the media description, with transceiver and muteTracks.
    if (direction_is_send_only_or_inactive(direction) && fired_was_recv)
        process_removal_of_remote_track(transceiver, mute_tracks);

    // 5. Set transceiver.[[FiredDirection]] to direction.
    transceiver.set_fired_direction(direction);
}

void RTCPeerConnection::on_remote_track_added(u64 receiver_id, u64 transceiver_id, String kind_string, Vector<String> stream_ids)
{
    auto& settings_object = relevant_settings_object();
    HTML::TemporaryExecutionContext context(settings_object);

    auto kind = kind_string == "video"sv ? Bindings::MediaStreamTrackKind::Video : Bindings::MediaStreamTrackKind::Audio;

    // The backend tells us which transceiver the track arrived on: one of ours, or one that a remote description made,
    // which we know by the id the backend gave it from then on. Without an id, match a transceiver of matching kind
    // whose [[FiredDirection]] hasn't already been set to a receive direction, and synthesize one if the remote
    // surprised us with a track we never asked for.
    // (Spec: this matching is normally done by "apply a remote description"; we get a
    //  pre-matched track via IPC, so we approximate the same selection here.)
    GC::Ptr<RTCRtpTransceiver> transceiver;
    if (transceiver_id != 0) {
        for (auto& t : m_transceivers) {
            if (t->transceiver_id() == transceiver_id && t->kind() == kind && !t->is_stopped()) {
                transceiver = t;
                break;
            }
        }
    }
    for (auto& t : m_transceivers) {
        if (transceiver || transceiver_id != 0)
            break;
        if (t->kind() != kind || t->is_stopped())
            continue;
        if (t->fired_direction().has_value() && direction_is_receive(t->fired_direction().value()))
            continue;
        transceiver = t;
    }
    if (!transceiver) {
        auto synth_sender_id = WebRTCAgent::the().next_sender_id();
        auto synth_sender_ssrc = WebRTCAgent::the().next_ssrc();
        auto sender = RTCRtpSender::create(*this, synth_sender_id, synth_sender_ssrc);
        auto receiver = RTCRtpReceiver::create(kind);
        auto new_transceiver = RTCRtpTransceiver::create(*this, sender, receiver, Bindings::RTCRtpTransceiverDirection::Recvonly, kind);
        new_transceiver->set_transceiver_id(transceiver_id);
        if (auto state = m_states_of_unknown_transceivers.take(transceiver_id); state.has_value())
            apply_transceiver_state(*new_transceiver, *state);
        m_transceivers.append(new_transceiver);
        transceiver = new_transceiver;
    }

    auto receiver = transceiver->receiver();
    m_remote_receivers_by_id.set(receiver_id, receiver);

    if (kind == Bindings::MediaStreamTrackKind::Video) {
        // Whatever starts playing the track, or a clone of it, partway through needs a frame to start decoding from.
        auto request_key_frame = [pc_id = m_pc_id, receiver_id] {
            if (auto* client = WebRTCAgent::the().existing_client())
                client->async_request_key_frame(pc_id, receiver_id);
        };
        if (auto source = receiver->encoded_video_source()) {
            source->set_key_frame_request_handler(move(request_key_frame));
        } else {
            auto new_source = MediaCapture::EncodedVideoSource::create(move(request_key_frame));
            receiver->set_encoded_video_source(new_source);
            receiver->track()->media().set_encoded_video_source(new_source);
        }
    }

    // Drive the spec's "process remote tracks" algorithm. The IPC only signals new
    // tracks today (no removals), so direction is recvonly.
    GC::RootVector<StreamTrackPair> add_list;
    GC::RootVector<StreamTrackPair> remove_list;
    GC::RootVector<TrackEventInit> track_event_inits;
    GC::RootVector<GC::Ref<MediaCapture::MediaStreamTrack>> mute_tracks;
    process_remote_tracks(*this, *transceiver, Bindings::RTCRtpTransceiverDirection::Recvonly,
        stream_ids, add_list, remove_list, track_event_inits, mute_tracks);

    // The apply-remote-description algorithm follows up by:
    //   - Adding each (stream, track) pair from addList to its stream's track set
    //     (which fires "addtrack" on the stream).
    //   - Removing each (stream, track) pair from removeList from its stream's track
    //     set (which fires "removetrack" on the stream).
    //   - Firing one RTCTrackEvent per init.
    //   - Muting each track in muteTracks.
    for (auto& pair : add_list)
        pair.stream->add_a_track(pair.track);
    for (auto& pair : remove_list)
        pair.stream->remove_a_track(pair.track);
    for (auto& init : track_event_inits)
        dispatch_event(*web_rust_rtc_track_event_create(settings_object, init.receiver.ptr(), init.track.ptr(), init.streams.data(), init.streams.size(), init.transceiver.ptr()));
    for (auto& track : mute_tracks)
        track->set_muted(true);

    // The backend only tells us of a track once media has arrived for it, which is when a receiver's track stops
    // being muted.
    receiver->track()->set_muted(false);
}

GC::Ptr<MediaCapture::MediaStream> RTCPeerConnection::find_or_create_remote_stream_for_msid(String const& msid)
{
    if (auto existing = m_remote_streams.get(msid); existing.has_value())
        return existing.value();
    auto fresh = MediaCapture::MediaStream::create_with_id(Utf16String::from_utf8(msid));
    m_remote_streams.set(msid, fresh);
    return fresh;
}

void RTCPeerConnection::stop_sender(RTCRtpSender& sender)
{
    auto id = sender.sender_id();
    m_outgoing_audio_pipelines.remove(id);
    stop_outgoing_video_for_sender(id);
    if (m_requested_senders.contains(id)) {
        if (auto* client = WebRTCAgent::the().existing_client())
            client->async_remove_track(m_pc_id, id);
    }
    m_requested_senders.remove(id);
    m_ready_senders.remove(id);
}

WebIDL::ExceptionOr<void> RTCPeerConnection::remove_track(GC::Ref<RTCRtpSender> sender)
{
    if (m_is_closed)
        return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
    if (sender->connection().ptr() != this)
        return WebIDL::InvalidAccessError::create("Sender belongs to another connection"_utf16);
    if (!sender->track())
        return {};
    stop_sender(*sender);
    sender->set_track(nullptr);
    for (auto& transceiver : m_transceivers) {
        if (transceiver->sender() != sender)
            continue;
        if (transceiver->direction() == Bindings::RTCRtpTransceiverDirection::Sendrecv)
            transceiver->set_direction(Bindings::RTCRtpTransceiverDirection::Recvonly);
        else if (transceiver->direction() == Bindings::RTCRtpTransceiverDirection::Sendonly)
            transceiver->set_direction(Bindings::RTCRtpTransceiverDirection::Inactive);
    }
    update_negotiation_needed_flag();
    return {};
}

static constexpr u32 VIDEO_CLOCK_RATE = 90'000;
// Opus is sent at 48 kHz, which is also its RTP clock rate.
static constexpr u32 AUDIO_CLOCK_RATE = 48'000;

static Optional<Media::CodecID> video_codec_from_name(StringView name);

static StringView name_of_video_codec(Media::CodecID codec)
{
    switch (codec) {
    case Media::CodecID::VP8:
        return "VP8"sv;
    case Media::CodecID::VP9:
        return "VP9"sv;
    case Media::CodecID::H264:
        return "H264"sv;
    default:
        return {};
    }
}

static Vector<String> sendable_video_codecs()
{
    Vector<String> codecs;
    for (auto codec : MediaCapture::VideoTrackEncoder::supported_codecs()) {
        if (auto name = name_of_video_codec(codec); !name.is_empty())
            codecs.append(MUST(String::from_utf8(name)));
    }
    return codecs;
}

void RTCPeerConnection::on_sender_track_changed(RTCRtpSender& sender)
{
    if (m_is_closed)
        return;
    auto sender_id = sender.sender_id();
    m_outgoing_audio_pipelines.remove(sender_id);
    stop_outgoing_video_for_sender(sender_id);
    auto track = sender.track();
    if (!track)
        return;
    if (m_ready_senders.contains(sender_id)) {
        if (track->is_audio())
            start_outgoing_audio_for_sender(sender);
        else
            start_outgoing_video_for_sender(sender);
        return;
    }
    if (m_requested_senders.contains(sender_id))
        return;
    m_requested_senders.set(sender_id);
    auto* client = WebRTCAgent::the().existing_client();
    if (!client)
        return;
    if (track->is_audio())
        client->async_add_audio_track(m_pc_id, sender_id);
    else
        client->async_add_video_track(m_pc_id, sender_id, sendable_video_codecs());
}

GC::Ptr<RTCRtpSender> RTCPeerConnection::find_sender(u64 sender_id) const
{
    for (auto const& transceiver : m_transceivers) {
        if (transceiver->sender()->sender_id() == sender_id)
            return transceiver->sender();
    }
    return nullptr;
}

// The backend has given a sender what it sends through, and says which SSRC that goes out under.
void RTCPeerConnection::on_sender_track_ready(u64 sender_id, u32 ssrc)
{
    if (m_is_closed)
        return;
    auto sender = find_sender(sender_id);
    if (!sender) {
        dbgln_if(WEBRTC_DEBUG, "RTCPeerConnection: on_sender_track_ready for unknown sender_id={}", sender_id);
        return;
    }
    if (!m_requested_senders.contains(sender_id))
        return;
    sender->set_ssrc(ssrc);
    m_ready_senders.set(sender_id);
    auto track = sender->track();
    if (!track)
        return;
    if (track->is_audio()) {
        if (!m_outgoing_audio_pipelines.contains(sender_id))
            start_outgoing_audio_for_sender(*sender);
    } else if (!m_outgoing_video.contains(sender_id)) {
        start_outgoing_video_for_sender(*sender);
    }
}

void RTCPeerConnection::on_sender_transform_changed(RTCRtpSender& sender)
{
    auto script_transform = sender.script_transform();
    if (!script_transform)
        return;
    auto sender_id = sender.sender_id();
    if (script_transform->has_frame_written_callback())
        return;
    script_transform->set_on_frame_written([self = GC::Weak { *this }, sender_id](EncodedFrame frame) {
        if (self)
            self->on_outgoing_encrypted_frame(sender_id, move(frame));
    });
}

void RTCPeerConnection::start_outgoing_video_for_sender(GC::Ref<RTCRtpSender> sender)
{
    auto sender_id = sender->sender_id();
    auto track = sender->track();
    if (!track || !track->is_video())
        return;
    // Nothing is sent until the session has a codec for the sender that there is an encoder for.
    auto codec = m_sender_video_codecs.get(sender_id);
    if (!codec.has_value())
        return;

    auto sink = adopt_ref(*new MediaCapture::VideoFrameSink);
    sink->codec = codec->codec;
    sink->on_frame = [weak_self = GC::Weak { *this }, sender_id](MediaCapture::EncodedVideoFrame const& frame) {
        if (auto self = weak_self.ptr())
            self->route_outgoing_video_frame(sender_id, frame);
    };
    sink->on_output_change = [weak_self = GC::Weak { *this }, sender_id] {
        if (auto self = weak_self.ptr())
            self->update_black_video_for_sender(sender_id);
    };
    OutgoingVideo video;
    video.sink = sink;
    video.track = track;
    video.codec = *codec;
    video.pipeline = m_next_outgoing_video_pipeline++;
    m_outgoing_video.set(sender_id, move(video));
    // The track gives a new sink a key frame to begin with.
    track->media().add_video_sink(sink);
    update_black_video_for_sender(sender_id);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
void RTCPeerConnection::update_black_video_for_sender(u64 sender_id)
{
    auto video = m_outgoing_video.get(sender_id);
    if (!video.has_value() || !video->track)
        return;
    auto& track = *video->track;

    // If track is ended, or if the track's output is disabled, i.e. the track is disabled and/or muted, the
    // RTCRtpSender MUST send black frames (video) and MUST NOT send (audio). In the case of video, the RTCRtpSender
    // SHOULD send one black frame per second.
    // NB: The MediaServer repeats a source's latest picture every second.
    auto sends_black = track.output_is_disabled() || track.track_ready_state() == Bindings::MediaStreamTrackState::Ended;
    if (!sends_black) {
        if (!video->sends_black)
            return;
        video->sends_black = false;
        video->black_frame_encoder = nullptr;
        // NB: The track's own frames go out again from a key frame.
        video->sink->needs_key_frame = true;
        track.media().request_video_key_frame();
        return;
    }

    video->sends_black = true;
    if (video->black_frame_encoder)
        return;
    // NB: Black frames are sent at the size of the track's latest key frame, or of the pictures of a track that hasn't
    //     given one.
    Optional<Gfx::IntSize> size;
    if (video->key_frame_format_tracker)
        size = video->key_frame_format_tracker->picture_size();
    if (!size.has_value())
        size = track.media().video_picture_size();
    if (!size.has_value() || size->is_empty())
        return;
    video->black_frame_encoder = MediaCapture::VideoTrackEncoder::create(video->codec.codec, MediaCapture::BlackVideoSource::create(*size), [weak_self = GC::Weak { *this }, sender_id](Media::CodecID codec_id, bool is_key_frame, MonotonicTime captured_at, ReadonlyBytes data) {
        if (auto self = weak_self.ptr())
            self->send_outgoing_video_frame(sender_id, { .codec_id = codec_id, .is_key_frame = is_key_frame, .captured_at = captured_at, .data = data });
    });
}

void RTCPeerConnection::stop_outgoing_video_for_sender(u64 sender_id)
{
    auto video = m_outgoing_video.take(sender_id);
    if (!video.has_value())
        return;
    if (video->sink) {
        video->sink->on_frame = nullptr;
        video->sink->on_output_change = nullptr;
    }
    if (video->track && video->sink)
        video->track->media().remove_video_sink(*video->sink);
}

void RTCPeerConnection::route_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const& frame)
{
    if (m_is_closed)
        return;
    auto video = m_outgoing_video.get(sender_id);
    auto sender = find_sender(sender_id);
    if (!video.has_value() || !sender)
        return;

    // FIXME: A track that carries what another connection received may be in another codec, which this should
    //        decode and encode again in the sender's.
    if (frame.codec_id != video->codec.codec) {
        if (!video->has_warned_about_codec)
            dbgln("RTCPeerConnection: Not sending a track's video, which is in {} and would have to be in {}", frame.codec_id, video->codec.codec);
        video->has_warned_about_codec = true;
        return;
    }

    // The parameter sets that give a size come with key frames, so the frames between them are left unread.
    if (frame.is_key_frame) {
        if (!video->key_frame_format_tracker)
            video->key_frame_format_tracker = MediaClient::StreamFormatTracker::create(frame.codec_id);
        video->key_frame_format_tracker->apply_frame_data(frame.data);
    }
    if (video->sends_black) {
        // The black frames start once a key frame has given their size.
        update_black_video_for_sender(sender_id);
        return;
    }
    send_outgoing_video_frame(sender_id, frame);
}

void RTCPeerConnection::send_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const& frame)
{
    auto video = m_outgoing_video.get(sender_id);
    auto sender = find_sender(sender_id);
    if (m_is_closed || !video.has_value() || !sender)
        return;

    auto payload = ByteBuffer::copy(frame.data);
    if (payload.is_error())
        return;
    if (!video->first_captured_at.has_value())
        video->first_captured_at = frame.captured_at;
    auto elapsed = frame.captured_at - video->first_captured_at.value();
    EncodedFrame encoded_frame {
        .payload = payload.release_value(),
        .ssrc = sender->ssrc(),
        .payload_type = video->codec.payload_type,
        // NB: RTP timestamps wrap around.
        .rtp_timestamp = static_cast<u32>(elapsed.to_microseconds() * VIDEO_CLOCK_RATE / 1'000'000),
        .sequence_number = video->next_sequence_number++,
        .video = EncodedFrame::Video {
            .codec = frame.codec_id,
            .is_key_frame = frame.is_key_frame,
            .frame_id = video->next_frame_id++,
            .sender_pipeline = video->pipeline,
        },
    };

    // https://w3c.github.io/webrtc-encoded-transform/#stream-processing
    // The frame goes through the sender's transform, if it has one, and what the transform writes is what is sent.
    if (auto script_transform = sender->script_transform()) {
        script_transform->enqueue_encoded_frame(move(encoded_frame));
        return;
    }
    // FIXME: An SFrame transform should encrypt the frame, rather than keep it from being sent.
    if (!sender->has_transform())
        on_outgoing_encrypted_frame(sender_id, move(encoded_frame));
}

// The session has settled on what a sender's video is sent in, or on something else than before.
void RTCPeerConnection::on_video_sender_codec(u64 sender_id, String codec, u8 payload_type)
{
    if (m_is_closed)
        return;
    auto codec_id = video_codec_from_name(codec);
    if (codec_id.has_value() && MediaCapture::VideoTrackEncoder::supported_codecs().contains_slow(*codec_id)) {
        m_sender_video_codecs.set(sender_id, { .codec = *codec_id, .payload_type = payload_type });
    } else {
        if (m_outgoing_video.contains(sender_id))
            dbgln("RTCPeerConnection: The session has no codec to send video in that there is an encoder for");
        m_sender_video_codecs.remove(sender_id);
    }

    auto was_sending = m_outgoing_video.contains(sender_id);
    stop_outgoing_video_for_sender(sender_id);
    auto sender = find_sender(sender_id);
    if (sender && (was_sending || m_ready_senders.contains(sender_id)))
        start_outgoing_video_for_sender(*sender);
}

// The end receiving a sender's video has lost too much of it to go on decoding.
void RTCPeerConnection::on_key_frame_requested(u64 sender_id)
{
    if (m_is_closed)
        return;
    if (auto video = m_outgoing_video.get(sender_id); video.has_value())
        request_key_frame_for_outgoing_video(video.value());
}

void RTCPeerConnection::request_key_frame_for_outgoing_video(OutgoingVideo& video)
{
    if (video.black_frame_encoder)
        video.black_frame_encoder->request_key_frame();
    else if (video.track)
        video.track->media().request_video_key_frame();
}

void RTCPeerConnection::start_outgoing_audio_for_sender(GC::Ref<RTCRtpSender> sender)
{
    auto sender_id = sender->sender_id();
    auto track = sender->track();
    if (!track) {
        dbgln_if(WEBRTC_DEBUG, "RTCPeerConnection: sender_id={} has no track yet, deferring", sender_id);
        return;
    }
    auto pipeline = make<OutgoingAudioPipeline>();
    pipeline->track = track;
    pipeline->subscription = make<MediaCapture::AudioTrackSource::Subscription>(*track->media().audio_source(), [pc_id = m_pc_id, sender_id, pipeline = pipeline.ptr()](MediaClient::RemoteLiveAudioSource const& source) {
        auto on_frame = [pc_id, sender_id](u64 first_sample_index, ByteBuffer packet) {
            if (auto self = WebRTCAgent::the().find_peer_connection(pc_id))
                self->route_outgoing_audio(sender_id, first_sample_index, move(packet));
        };
        auto on_refused = [pc_id, sender_id] {
            if (auto self = WebRTCAgent::the().find_peer_connection(pc_id))
                self->m_outgoing_audio_pipelines.remove(sender_id);
        };
        pipeline->encoder = MediaClient::RemoteAudioEncoder::create(source, Media::CodecID::Opus, move(on_frame), move(on_refused));
    });
    m_outgoing_audio_pipelines.set(sender_id, move(pipeline));
}

void RTCPeerConnection::route_outgoing_audio(u64 sender_id, u64 first_sample_index, ByteBuffer packet)
{
    if (m_is_closed)
        return;
    auto it = m_outgoing_audio_pipelines.find(sender_id);
    if (it == m_outgoing_audio_pipelines.end())
        return;
    auto& pipeline = *it->value;
    if (!pipeline.timestamp_origin.has_value())
        pipeline.timestamp_origin = first_sample_index;

    // https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    // A disabled, muted or ended track sends nothing. Its sample clock keeps running.
    auto track = pipeline.track;
    if (!track || track->output_is_disabled() || track->track_ready_state() == Bindings::MediaStreamTrackState::Ended)
        return;

    for (auto& transceiver : m_transceivers) {
        auto sender = transceiver->sender();
        if (sender->sender_id() != sender_id)
            continue;
        EncodedFrame frame {
            .payload = move(packet),
            .ssrc = sender->ssrc(),
            .payload_type = 111, // Opus
            .rtp_timestamp = static_cast<u32>(first_sample_index - pipeline.timestamp_origin.value()),
            .sequence_number = pipeline.next_sequence_number++,
            .video = {},
        };
        if (auto transform = sender->script_transform())
            transform->enqueue_encoded_frame(move(frame));
        else if (!sender->has_transform())
            on_outgoing_encrypted_frame(sender_id, move(frame));
        return;
    }
}

// The time since the frame before, or the given duration for a first frame.
static u32 duration_since_last_sent_frame_micros(Optional<u32>& last_sent_rtp_timestamp, u32 rtp_timestamp, u32 clock_rate, u32 first_frame_duration_micros)
{
    static constexpr u32 maximum_frame_duration_micros = 5'000'000;
    auto duration_micros = first_frame_duration_micros;
    if (last_sent_rtp_timestamp.has_value()) {
        // RTP timestamps wrap around, and so does their difference.
        u32 ticks = rtp_timestamp - last_sent_rtp_timestamp.value();
        duration_micros = static_cast<u32>(min<u64>(static_cast<u64>(ticks) * 1'000'000 / clock_rate, maximum_frame_duration_micros));
    }
    last_sent_rtp_timestamp = rtp_timestamp;
    return duration_micros;
}

// Hands the backend a frame that is ready for the wire: encoded, and transformed if the sender has a transform.
void RTCPeerConnection::on_outgoing_encrypted_frame(u64 sender_id, EncodedFrame frame)
{
    if (m_is_closed)
        return;
    auto* client = WebRTCAgent::the().client();
    if (!client)
        return;
    dbgln_if(WEBRTC_DEBUG, "RTCPeerConnection: shipping encoded frame to rust sender_id={} len={}", sender_id, frame.payload.size());

    // The backend stamps each frame with its own clock and then moves the clock on by the duration given with the
    // frame. Given the time since the frame before, the clock keeps the pace of the frames, one frame late, and goes on
    // past the time that nothing was sent, such as while a track's output was disabled.
    if (!frame.video.has_value()) {
        static constexpr u32 FRAME_DURATION_MICROS = 20'000;
        auto duration_micros = FRAME_DURATION_MICROS;
        if (auto pipeline = m_outgoing_audio_pipelines.get(sender_id); pipeline.has_value())
            duration_micros = duration_since_last_sent_frame_micros(pipeline.value()->last_sent_rtp_timestamp, frame.rtp_timestamp, AUDIO_CLOCK_RATE, FRAME_DURATION_MICROS);
        client->async_audio_track_encoded_frame(sender_id, duration_micros, frame.payload.bytes());
        return;
    }

    auto video = m_outgoing_video.get(sender_id);
    if (!video.has_value() || frame.video->sender_pipeline != video->pipeline)
        return;
    static constexpr u32 FIRST_FRAME_DURATION_MICROS = 33'333;
    auto duration_micros = duration_since_last_sent_frame_micros(video->last_sent_rtp_timestamp, frame.rtp_timestamp, VIDEO_CLOCK_RATE, FIRST_FRAME_DURATION_MICROS);
    client->async_video_track_encoded_frame(sender_id, duration_micros, frame.payload.bytes());
}

// The remote end has stopped sending what a receiver was receiving, as a remote description said it would: the
// receiver's media description is inactive now, or names another source.
void RTCPeerConnection::on_remote_track_ended(u64 receiver_id)
{
    if (m_is_closed)
        return;
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    m_receiver_audio_decoders.remove(receiver_id);
    m_received_video.remove(receiver_id);
    m_receivers_with_undeliverable_video.remove(receiver_id);
    m_script_transforms_writing_to_receiver.remove(receiver_id);
    m_receiver_audio_ssrcs.remove(receiver_id);
    m_delivered_video_frames.remove_all_matching([&](u32, DeliveredVideoFrames const& delivered) { return delivered.receiver_id == receiver_id; });

    auto receiver = m_remote_receivers_by_id.take(receiver_id);
    if (!receiver.has_value())
        return;
    // The receiver may already be receiving the source that took this one's place.
    for (auto const& [_, other_receiver] : m_remote_receivers_by_id) {
        if (other_receiver == *receiver)
            return;
    }
    auto transceiver = m_transceivers.find_if([&](auto& candidate) { return candidate->receiver() == *receiver; });
    if (transceiver.is_end() || (*transceiver)->is_stopped())
        return;

    // The track isn't over: its transceiver may be given something else to receive, which the track then carries.
    // This is what applying the remote description does for a media description that stops sending, in
    // https://w3c.github.io/webrtc-pc/#set-the-session-description.
    // FIXME: Do this when the description is applied, going by what it says, rather than when the backend notices.
    //        A media description that goes inactive without dropping its source isn't noticed at all.
    GC::RootVector<StreamTrackPair> add_list;
    GC::RootVector<StreamTrackPair> remove_list;
    GC::RootVector<TrackEventInit> track_event_inits;
    GC::RootVector<GC::Ref<MediaCapture::MediaStreamTrack>> mute_tracks;
    process_remote_tracks(*this, **transceiver, Bindings::RTCRtpTransceiverDirection::Inactive,
        {}, add_list, remove_list, track_event_inits, mute_tracks);
    for (auto& pair : remove_list)
        pair.stream->remove_a_track(pair.track);
    for (auto& track : mute_tracks)
        track->set_muted(true);
}

static Optional<Media::CodecID> video_codec_from_name(StringView name)
{
    if (name == "VP8"sv)
        return Media::CodecID::VP8;
    if (name == "VP9"sv)
        return Media::CodecID::VP9;
    if (name == "H264"sv)
        return Media::CodecID::H264;
    return {};
}

MonotonicTime RTCPeerConnection::ReceivedMediaTiming::capture_time_of(u32 rtp_timestamp, u32 clock_rate, MonotonicTime arrived_at)
{
    // A frame that arrives this much later than its RTP timestamp puts it is taken to follow a stall or a jump in the
    // sender's clock, rather than a slow network.
    static constexpr auto maximum_lateness = AK::Duration::from_milliseconds(500);

    if (!m_last_rtp_timestamp.has_value()) {
        m_last_rtp_timestamp = rtp_timestamp;
        m_anchor_time = arrived_at;
        return arrived_at;
    }
    // Frames are close together, so the difference to the last one is small unless the timestamp wrapped around.
    m_elapsed_rtp_ticks += static_cast<i32>(rtp_timestamp - m_last_rtp_timestamp.value());
    m_last_rtp_timestamp = rtp_timestamp;

    // A frame can't have been captured after it arrived, so one that arrives sooner than the timing so far allows is
    // what the frames after it are timed from.
    auto capture_time = m_anchor_time + AK::Duration::from_time_units(m_elapsed_rtp_ticks - m_anchor_rtp_ticks, 1, clock_rate);
    if (capture_time > arrived_at || arrived_at - capture_time > maximum_lateness) {
        m_anchor_rtp_ticks = m_elapsed_rtp_ticks;
        m_anchor_time = arrived_at;
        return arrived_at;
    }
    return capture_time;
}

void RTCPeerConnection::on_encoded_video_frame_received(u64 receiver_id, u32 ssrc, Vector<u32> csrcs, u32 rtp_timestamp, u8 payload_type, String codec, bool is_key_frame, ByteBuffer payload)
{
    if (m_is_closed)
        return;
    auto receiver = m_remote_receivers_by_id.get(receiver_id);
    if (!receiver.has_value())
        return;

    auto codec_id = video_codec_from_name(codec);
    auto script_transform = (*receiver)->script_transform();
    // FIXME: Pass video through SFrame transforms too.
    if (!codec_id.has_value() || (!script_transform && (*receiver)->has_transform())) {
        if (m_receivers_with_undeliverable_video.set(receiver_id) == HashSetResult::InsertedNewEntry)
            dbgln("RTCPeerConnection: Unable to deliver {} video of receiver {}{}", codec, receiver_id, codec_id.has_value() ? ", which has an SFrame transform"sv : ""sv);
        return;
    }

    (*receiver)->received_frame(ssrc, rtp_timestamp, csrcs);
    EncodedFrame frame {
        .payload = move(payload),
        .ssrc = ssrc,
        .payload_type = payload_type,
        .rtp_timestamp = rtp_timestamp,
        .sequence_number = 0,
        .video = EncodedFrame::Video {
            .codec = *codec_id,
            .is_key_frame = is_key_frame,
            .frame_id = m_received_video.ensure(receiver_id).next_frame_id++,
            .receiver_id = receiver_id,
        },
    };
    if (!script_transform) {
        deliver_received_video_frame(receiver_id, move(frame));
        return;
    }

    deliver_frames_written_by(*script_transform, receiver_id, [](RTCPeerConnection& self, u64 receiver_id, EncodedFrame frame) {
        if (frame.video.has_value() && frame.video->receiver_id == receiver_id)
            self.deliver_received_video_frame(receiver_id, move(frame));
    });
    script_transform->enqueue_encoded_frame(move(frame));
}

void RTCPeerConnection::deliver_frames_written_by(RTCRtpScriptTransform& script_transform, u64 receiver_id, Function<void(RTCPeerConnection&, u64 receiver_id, EncodedFrame)> deliver)
{
    if (auto writing = m_script_transforms_writing_to_receiver.get(receiver_id); script_transform.has_frame_written_callback() && writing.has_value() && writing->ptr().ptr() == &script_transform)
        return;
    m_script_transforms_writing_to_receiver.set(receiver_id, script_transform);
    script_transform.set_on_frame_written([self = GC::Weak { *this }, receiver_id, deliver = move(deliver)](EncodedFrame frame) {
        if (self)
            deliver(*self, receiver_id, move(frame));
    });
}

void RTCPeerConnection::deliver_received_video_frame(u64 receiver_id, EncodedFrame frame)
{
    static constexpr u32 VIDEO_RTP_CLOCK_RATE = 90'000;

    if (m_is_closed)
        return;
    auto receiver = m_remote_receivers_by_id.get(receiver_id);
    if (!receiver.has_value())
        return;
    auto const& video = frame.video.value();
    auto& received = m_received_video.ensure(receiver_id);

    // The backend only lets through frames that follow on from each other, and a transform is free to undo that:
    // its script may drop a frame, or fall behind until frames are dropped for it.
    auto is_stale = received.last_delivered_frame_id.has_value() && video.frame_id <= *received.last_delivered_frame_id;
    auto follows_the_last_frame = received.last_delivered_frame_id.has_value() && video.frame_id == *received.last_delivered_frame_id + 1;
    if (is_stale || (!video.is_key_frame && !follows_the_last_frame)) {
        static constexpr auto KEY_FRAME_REQUEST_INTERVAL = AK::Duration::from_milliseconds(500);
        auto now = MonotonicTime::now();
        if (!is_stale && (!received.last_key_frame_request_time.has_value() || now - *received.last_key_frame_request_time >= KEY_FRAME_REQUEST_INTERVAL)) {
            received.last_key_frame_request_time = now;
            if (auto* client = WebRTCAgent::the().existing_client())
                client->async_request_key_frame(m_pc_id, receiver_id);
        }
        return;
    }
    received.last_delivered_frame_id = video.frame_id;
    received.last_key_frame_request_time = {};

    auto captured_at = received.timing.capture_time_of(frame.rtp_timestamp, VIDEO_RTP_CLOCK_RATE, MonotonicTime::now());

    HTML::TemporaryExecutionContext context(relevant_settings_object());
    // NB: The receiver's track and its clones share the source, so they all get the frame.
    RefPtr source = (*receiver)->encoded_video_source();
    if (!source)
        return;
    // Only a frame that a track gets can be shown.
    if (source->has_tracks()) {
        auto& delivered = m_delivered_video_frames.ensure(frame.ssrc);
        delivered.receiver_id = receiver_id;
        ++delivered.frames;
        if (video.is_key_frame)
            ++delivered.key_frames;
    }
    (*receiver)->delivered_frame(frame.ssrc, frame.rtp_timestamp, HighResolutionTime::get_time_origin_timestamp(relevant_settings_object()) + HighResolutionTime::current_high_resolution_time(relevant_settings_object()));
    source->deliver({
        .codec_id = video.codec,
        .is_key_frame = video.is_key_frame,
        .captured_at = captured_at,
        .data = frame.payload.bytes(),
    });
}

void RTCPeerConnection::on_encoded_audio_frame_received(u64 receiver_id, u32 ssrc, Vector<u32> csrcs, Optional<u8> audio_level, Vector<u8> csrc_levels, u32 rtp_timestamp, u16 sequence_number, u8 payload_type, ByteBuffer payload)
{
    auto receiver_iter = m_remote_receivers_by_id.get(receiver_id);
    if (!receiver_iter.has_value())
        return;
    auto receiver = *receiver_iter;
    receiver->received_frame(ssrc, rtp_timestamp, csrcs, audio_level, csrc_levels);

    auto script_transform = receiver->script_transform();
    if (!script_transform) {
        if (!receiver->has_transform())
            feed_decoded_audio(receiver_id, ssrc, payload_type, move(payload), rtp_timestamp);
        return;
    }
    m_receiver_audio_ssrcs.set(receiver_id, ssrc);
    deliver_frames_written_by(*script_transform, receiver_id, [](RTCPeerConnection& self, u64 receiver_id, EncodedFrame frame) {
        if (self.m_receiver_audio_ssrcs.get(receiver_id) == frame.ssrc)
            self.feed_decoded_audio(receiver_id, frame.ssrc, frame.payload_type, move(frame.payload), frame.rtp_timestamp);
    });

    script_transform->enqueue_encoded_frame({
        .payload = move(payload),
        .ssrc = ssrc,
        .payload_type = payload_type,
        .rtp_timestamp = rtp_timestamp,
        .sequence_number = sequence_number,
        .video = {},
    });
}

// Decode one decrypted audio packet and deliver the PCM through the receiver's track.
void RTCPeerConnection::feed_decoded_audio(u64 receiver_id, u32 ssrc, u8 payload_type, ByteBuffer payload, u32 rtp_timestamp)
{
    if (m_is_closed)
        return;
    auto receiver = m_remote_receivers_by_id.get(receiver_id);
    if (!receiver.has_value())
        return;

    // RFC 3551, 6: PCMU and PCMA have the static payload types 0 and 8, and are sampled at 8000 Hz in one channel.
    //     Opus, the only other codec that is negotiated for audio, has a dynamic payload type, and always runs at
    //     48 kHz; the channel count comes from the stream.
    static constexpr u8 PCMU_PAYLOAD_TYPE = 0;
    static constexpr u8 PCMA_PAYLOAD_TYPE = 8;
    auto codec = payload_type == PCMU_PAYLOAD_TYPE ? Media::CodecID::MuLaw
        : payload_type == PCMA_PAYLOAD_TYPE        ? Media::CodecID::ALaw
                                                   : Media::CodecID::Opus;
    auto is_opus = codec == Media::CodecID::Opus;
    auto sample_specification = is_opus ? Audio::SampleSpecification(48000, Audio::ChannelMap::stereo()) : Audio::SampleSpecification(8000, Audio::ChannelMap::mono());

    auto existing_decoder = m_receiver_audio_decoders.get(receiver_id);
    if (!existing_decoder.has_value() || existing_decoder->codec != codec) {
        auto decoder_or_error = MediaClient::AudioDecoder::try_create(codec, sample_specification, {});
        if (decoder_or_error.is_error()) {
            dbgln("RTCPeerConnection: {} decoder init failed for receiver={}: {}", codec, receiver_id, decoder_or_error.error().description());
            return;
        }
        m_receiver_audio_decoders.set(receiver_id, { .codec = codec, .decoder = decoder_or_error.release_value(), .timing = {} });
    }
    auto& receiver_decoder = m_receiver_audio_decoders.get(receiver_id).value();
    auto& decoder = *receiver_decoder.decoder;
    auto captured_at = receiver_decoder.timing.capture_time_of(rtp_timestamp, sample_specification.sample_rate(), MonotonicTime::now());

    auto timestamp = AK::Duration::from_time_units(rtp_timestamp, 1, sample_specification.sample_rate());
    if (auto result = decoder.receive_coded_data(timestamp, payload.bytes()); result.is_error()) {
        dbgln_if(WEBRTC_DEBUG, "RTCPeerConnection: {} receive_coded_data failed: {}", codec, result.error().description());
        return;
    }
    Media::AudioBlock block {};
    if (auto result = decoder.write_next_block(block); result.is_error() || block.is_empty())
        return;

    m_decoded_audio_scratch.resize(block.sample_count());
    block.copy_to_interleaved(m_decoded_audio_scratch.span());
    dbgln_if(WEBRTC_DEBUG, "RTCPeerConnection: decoded audio receiver={} frames={} spec={}", receiver_id, block.frame_count(), block.sample_specification());
    (*receiver)->delivered_frame(ssrc, rtp_timestamp, HighResolutionTime::get_time_origin_timestamp(relevant_settings_object()) + HighResolutionTime::current_high_resolution_time(relevant_settings_object()));
    (*receiver)->track()->media().deliver_audio_frames(m_decoded_audio_scratch.data(), block.frame_count(), block.channel_count(), block.sample_specification().sample_rate(), captured_at);
}

static Bindings::RTCSdpType parse_sdp_type(StringView s)
{
    if (s == "answer"sv)
        return Bindings::RTCSdpType::Answer;
    if (s == "pranswer"sv)
        return Bindings::RTCSdpType::Pranswer;
    if (s == "rollback"sv)
        return Bindings::RTCSdpType::Rollback;
    return Bindings::RTCSdpType::Offer;
}

void RTCPeerConnection::on_create_offer_result_received(u64 request_id, bool ok, String sdp_type, String sdp, String, String error_message)
{
    auto promise = m_pending_description_requests.take(request_id);
    if (!promise.has_value())
        return;
    auto& promise_ref = **promise;
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    if (!ok) {
        WebIDL::reject_promise(relevant_settings_object(), promise_ref, WebIDL::OperationError::create(Utf16String::from_utf8(error_message)));
        return;
    }
    m_last_created_offer = Utf16String::from_utf8(sdp);
    web_rust_rtc_resolve_promise_with_session_description_init(promise_ref, parse_sdp_type(sdp_type), Utf16String { m_last_created_offer }.into_raw());
}

void RTCPeerConnection::on_create_answer_result_received(u64 request_id, bool ok, String sdp_type, String sdp, String, String error_message)
{
    auto promise = m_pending_description_requests.take(request_id);
    if (!promise.has_value())
        return;
    auto& promise_ref = **promise;
    HTML::TemporaryExecutionContext context(relevant_settings_object());
    if (!ok) {
        WebIDL::reject_promise(relevant_settings_object(), promise_ref, WebIDL::OperationError::create(Utf16String::from_utf8(error_message)));
        return;
    }
    m_last_created_answer = Utf16String::from_utf8(sdp);
    web_rust_rtc_resolve_promise_with_session_description_init(promise_ref, parse_sdp_type(sdp_type), Utf16String { m_last_created_answer }.into_raw());
}

bool RTCPeerConnection::is_setting_local_description() const
{
    return any_of(m_pending_description_payloads, [](auto const& entry) { return entry.value.is_local; });
}

void RTCPeerConnection::update_transceivers(Vector<WebRTCClient::TransceiverState> const& states)
{
    for (auto const& state : states) {
        auto transceiver = m_transceivers.find_if([&](auto& candidate) { return candidate->transceiver_id() == state.transceiver_id; });
        if (transceiver.is_end()) {
            m_states_of_unknown_transceivers.set(state.transceiver_id, state);
            continue;
        }
        if ((*transceiver)->is_stopped())
            continue;
        apply_transceiver_state(**transceiver, state);
    }
}

void RTCPeerConnection::apply_transceiver_state(RTCRtpTransceiver& transceiver, WebRTCClient::TransceiverState const& state)
{
    transceiver.set_mid(state.mid.map([](String const& mid) { return Utf16String::from_utf8(mid); }));

    Optional<Bindings::RTCRtpTransceiverDirection> current_direction;
    if (state.current_direction == "sendrecv"sv)
        current_direction = Bindings::RTCRtpTransceiverDirection::Sendrecv;
    else if (state.current_direction == "sendonly"sv)
        current_direction = Bindings::RTCRtpTransceiverDirection::Sendonly;
    else if (state.current_direction == "recvonly"sv)
        current_direction = Bindings::RTCRtpTransceiverDirection::Recvonly;
    else if (state.current_direction == "inactive"sv)
        current_direction = Bindings::RTCRtpTransceiverDirection::Inactive;
    transceiver.set_current_direction(current_direction);
}

void RTCPeerConnection::on_set_local_description_result_received(u64 request_id, bool ok, String, String error_message, Vector<WebRTCClient::TransceiverState> transceivers)
{
    if (ok)
        update_transceivers(transceivers);
    settle_local_description(request_id, ok, error_message);

    // The page has seen the description by now, along with whatever its promise's reactions did with it, so the
    // candidates gathered for it can follow.
    if (!is_setting_local_description()) {
        auto held_events = move(m_held_ice_events);
        for (auto& event : held_events)
            event();
    }
}

void RTCPeerConnection::settle_local_description(u64 request_id, bool ok, String const& error_message)
{
    auto promise = m_pending_void_requests.take(request_id);
    auto payload = m_pending_description_payloads.take(request_id);
    if (!promise.has_value())
        return;
    auto& settings_object = relevant_settings_object();
    auto& promise_ref = **promise;
    HTML::TemporaryExecutionContext context(settings_object);
    if (!ok) {
        apply_held_signaling_state();
        WebIDL::reject_promise(relevant_settings_object(), promise_ref, WebIDL::OperationError::create(Utf16String::from_utf8(error_message)));
        return;
    }
    if (payload.has_value() && payload->is_local) {
        auto description = RTCSessionDescription::create(payload->type, payload->sdp);
        switch (payload->type) {
        case Bindings::RTCSdpType::Offer:
        case Bindings::RTCSdpType::Pranswer:
            m_pending_local_description = description;
            break;
        case Bindings::RTCSdpType::Answer:
            m_current_local_description = description;
            m_current_remote_description = m_pending_remote_description;
            m_pending_local_description = nullptr;
            m_pending_remote_description = nullptr;
            m_restart_ice = false;
            break;
        case Bindings::RTCSdpType::Rollback:
            m_pending_local_description = nullptr;
            m_pending_remote_description = nullptr;
            break;
        }
    }
    apply_held_signaling_state();
    WebIDL::resolve_promise(promise_ref);
}

void RTCPeerConnection::on_set_remote_description_result_received(u64 request_id, bool ok, String, String error_message, Vector<WebRTCClient::TransceiverState> transceivers)
{
    if (ok)
        update_transceivers(transceivers);
    auto promise = m_pending_void_requests.take(request_id);
    auto payload = m_pending_description_payloads.take(request_id);
    if (!promise.has_value())
        return;
    auto& settings_object = relevant_settings_object();
    auto& promise_ref = **promise;
    HTML::TemporaryExecutionContext context(settings_object);
    if (!ok) {
        apply_held_signaling_state();
        WebIDL::reject_promise(relevant_settings_object(), promise_ref, WebIDL::OperationError::create(Utf16String::from_utf8(error_message)));
        return;
    }
    if (payload.has_value() && !payload->is_local) {
        auto description = RTCSessionDescription::create(payload->type, payload->sdp);
        switch (payload->type) {
        case Bindings::RTCSdpType::Offer:
        case Bindings::RTCSdpType::Pranswer:
            m_pending_remote_description = description;
            break;
        case Bindings::RTCSdpType::Answer:
            m_current_remote_description = description;
            m_current_local_description = m_pending_local_description;
            m_pending_local_description = nullptr;
            m_pending_remote_description = nullptr;
            m_restart_ice = false;
            break;
        case Bindings::RTCSdpType::Rollback:
            m_pending_local_description = nullptr;
            m_pending_remote_description = nullptr;
            break;
        }
    }
    apply_held_signaling_state();
    WebIDL::resolve_promise(promise_ref);
}

void RTCPeerConnection::on_add_ice_candidate_result_received(u64 request_id, bool ok, String, String error_message)
{
    auto promise = m_pending_void_requests.take(request_id);
    if (!promise.has_value())
        return;
    auto& settings_object = relevant_settings_object();
    auto& promise_ref = **promise;
    HTML::TemporaryExecutionContext context(settings_object);
    if (!ok)
        WebIDL::reject_promise(relevant_settings_object(), promise_ref, WebIDL::OperationError::create(Utf16String::from_utf8(error_message)));
    else
        WebIDL::resolve_promise(promise_ref);
}

void RTCPeerConnection::on_remote_data_channel_received(u64 channel_id, String label, bool ordered, Optional<u16> max_packet_life_time, Optional<u16> max_retransmits, String protocol, bool negotiated, Optional<u16> id)
{
    if (m_is_closed)
        return;
    auto& settings_object = relevant_settings_object();
    HTML::TemporaryExecutionContext context(settings_object);
    auto channel = RTCDataChannel::create(settings_object, channel_id, Utf16String::from_utf8(label), ordered, max_packet_life_time, max_retransmits, Utf16String::from_utf8(protocol), negotiated, id, Bindings::RTCDataChannelState::Open);
    m_data_channels.append(channel);
    m_data_channels_by_id.set(channel_id, channel);
    WebRTCAgent::the().register_data_channel(channel_id, channel);
    dispatch_event(*web_rust_rtc_data_channel_event_create(settings_object, channel.ptr()));
}

// The steps of the members of RTCPeerConnection that the Rust bindings run in C++, see
// Bindings/Rust/src/web_rtc/rtc_peer_connection.rs.
enum class RTCPeerConnectionSteps : u8 {
    LocalDescription,
    CurrentLocalDescription,
    PendingLocalDescription,
    RemoteDescription,
    CurrentRemoteDescription,
    PendingRemoteDescription,
    SignalingState,
    IceGatheringState,
    IceConnectionState,
    ConnectionState,
    Sctp,
    RestartIce,
    Close,
};

// NB: The Rust bindings get a state back by its index in its enumeration, see rtc_peer_connection.rs.
static_assert(to_underlying(Bindings::RTCSignalingState::Stable) == 0);
static_assert(to_underlying(Bindings::RTCSignalingState::Closed) == 5);
static_assert(to_underlying(Bindings::RTCIceGatheringState::New) == 0);
static_assert(to_underlying(Bindings::RTCIceGatheringState::Complete) == 2);
static_assert(to_underlying(Bindings::RTCIceConnectionState::Closed) == 0);
static_assert(to_underlying(Bindings::RTCIceConnectionState::Connected) == 6);
static_assert(to_underlying(Bindings::RTCPeerConnectionState::Closed) == 0);
static_assert(to_underlying(Bindings::RTCPeerConnectionState::Connected) == 5);

extern "C" {

WEB_API FlatPtr web_rtc_peer_connection_steps(RTCPeerConnection&, RTCPeerConnectionSteps);

// Returns the cell of a description or of the SCTP transport, or null, or a state by its index in its enumeration.
FlatPtr web_rtc_peer_connection_steps(RTCPeerConnection& connection, RTCPeerConnectionSteps steps)
{
    auto cell = [](auto pointer) { return bit_cast<FlatPtr>(static_cast<Bindings::RustInterfaceCell*>(pointer.ptr())); };
    switch (steps) {
    case RTCPeerConnectionSteps::LocalDescription:
        return cell(connection.local_description());
    case RTCPeerConnectionSteps::CurrentLocalDescription:
        return cell(connection.current_local_description());
    case RTCPeerConnectionSteps::PendingLocalDescription:
        return cell(connection.pending_local_description());
    case RTCPeerConnectionSteps::RemoteDescription:
        return cell(connection.remote_description());
    case RTCPeerConnectionSteps::CurrentRemoteDescription:
        return cell(connection.current_remote_description());
    case RTCPeerConnectionSteps::PendingRemoteDescription:
        return cell(connection.pending_remote_description());
    case RTCPeerConnectionSteps::SignalingState:
        return to_underlying(connection.signaling_state());
    case RTCPeerConnectionSteps::IceGatheringState:
        return to_underlying(connection.ice_gathering_state());
    case RTCPeerConnectionSteps::IceConnectionState:
        return to_underlying(connection.ice_connection_state());
    case RTCPeerConnectionSteps::ConnectionState:
        return to_underlying(connection.connection_state());
    case RTCPeerConnectionSteps::Sctp:
        return cell(connection.sctp());
    case RTCPeerConnectionSteps::RestartIce:
        connection.restart_ice();
        return 0;
    case RTCPeerConnectionSteps::Close:
        connection.close();
        return 0;
    }
    VERIFY_NOT_REACHED();
}

// Called by Bindings/Rust/src/web_rtc/rtc_peer_connection.rs, for the senders and transceivers of the connection.
HTML::EnvironmentSettingsObject* web_rtc_peer_connection_relevant_settings_object(RTCPeerConnection const&);
bool web_rtc_peer_connection_is_closed(RTCPeerConnection const&);
u64 web_rtc_peer_connection_id(RTCPeerConnection const&);
RTCRtpTransceiver* web_rtc_peer_connection_transceiver_of_sender(RTCPeerConnection const&, RTCRtpSender&);
void web_rtc_peer_connection_stop_sender(RTCPeerConnection&, RTCRtpSender&);
void web_rtc_peer_connection_update_negotiation_needed_flag(RTCPeerConnection&);
void web_rtc_peer_connection_on_sender_track_changed(RTCPeerConnection&, RTCRtpSender&);
void web_rtc_peer_connection_on_sender_transform_changed(RTCPeerConnection&, RTCRtpSender&);
}

HTML::EnvironmentSettingsObject* web_rtc_peer_connection_relevant_settings_object(RTCPeerConnection const& connection)
{
    return &connection.relevant_settings_object();
}

bool web_rtc_peer_connection_is_closed(RTCPeerConnection const& connection)
{
    return connection.is_closed();
}

u64 web_rtc_peer_connection_id(RTCPeerConnection const& connection)
{
    return connection.pc_id();
}

RTCRtpTransceiver* web_rtc_peer_connection_transceiver_of_sender(RTCPeerConnection const& connection, RTCRtpSender& sender)
{
    for (auto const& transceiver : connection.get_transceivers()) {
        if (transceiver->sender().ptr() == &sender)
            return transceiver.ptr();
    }
    return nullptr;
}

void web_rtc_peer_connection_stop_sender(RTCPeerConnection& connection, RTCRtpSender& sender)
{
    connection.stop_sender(sender);
}

void web_rtc_peer_connection_update_negotiation_needed_flag(RTCPeerConnection& connection)
{
    connection.update_negotiation_needed_flag();
}

void web_rtc_peer_connection_on_sender_track_changed(RTCPeerConnection& connection, RTCRtpSender& sender)
{
    connection.on_sender_track_changed(sender);
}

void web_rtc_peer_connection_on_sender_transform_changed(RTCPeerConnection& connection, RTCRtpSender& sender)
{
    connection.on_sender_transform_changed(sender);
}

// Bindings/Rust/src/web_rtc/rtc_peer_connection.rs shares these layouts.
struct IceServerABI {
    ReadonlySpan<FlatPtr> urls;
    bool urls_is_sequence;
    FlatPtr const* username;
    FlatPtr const* credential;
};

struct ConfigurationABI {
    ReadonlySpan<IceServerABI> ice_servers;
    ReadonlySpan<FlatPtr> certificates;
    Bindings::RTCIceTransportPolicy ice_transport_policy;
    Bindings::RTCBundlePolicy bundle_policy;
    Bindings::RTCRtcpMuxPolicy rtcp_mux_policy;
    u8 ice_candidate_pool_size;
};

struct DataChannelInitABI {
    bool ordered;
    u16 const* max_packet_life_time;
    u16 const* max_retransmits;
    FlatPtr protocol;
    bool negotiated;
    u16 const* id;
};

enum class RTCPeerConnectionList : u8 {
    Senders,
    Receivers,
    Transceivers,
};

extern "C" {

// Called by Bindings/Rust/src/web_rtc/rtc_peer_connection.rs, for the members of the connection.
Bindings::Wrappable* web_rtc_peer_connection_create(HTML::EnvironmentSettingsObject&, ConfigurationABI const&, DOM::RustFFI::HookException*);
WebIDL::Promise* web_rtc_peer_connection_create_offer(RTCPeerConnection&, bool ice_restart);
WebIDL::Promise* web_rtc_peer_connection_create_answer(RTCPeerConnection&);
WebIDL::Promise* web_rtc_peer_connection_set_local_description(RTCPeerConnection&, Bindings::RTCSdpType const* type, FlatPtr sdp);
WebIDL::Promise* web_rtc_peer_connection_set_remote_description(RTCPeerConnection&, Bindings::RTCSdpType, FlatPtr sdp);
WebIDL::Promise* web_rtc_peer_connection_add_ice_candidate(RTCPeerConnection&, FlatPtr candidate, FlatPtr const* sdp_mid, u16 const* sdp_m_line_index, FlatPtr const* username_fragment);
void web_rtc_peer_connection_get_configuration(RTCPeerConnection const&, void* steps_context, void (*steps)(void*, ConfigurationABI const&));
bool web_rtc_peer_connection_set_configuration(RTCPeerConnection&, ConfigurationABI const&, DOM::RustFFI::HookException*);
void web_rtc_peer_connection_list(RTCPeerConnection const&, RTCPeerConnectionList, void* list, void (*append)(void*, Bindings::RustInterfaceCell*));
RTCRtpSender* web_rtc_peer_connection_add_track(RTCPeerConnection&, MediaCapture::MediaStreamTrack&, ReadonlySpan<MediaCapture::MediaStream*> streams, DOM::RustFFI::HookException*);
bool web_rtc_peer_connection_remove_track(RTCPeerConnection&, RTCRtpSender&, DOM::RustFFI::HookException*);
RTCRtpTransceiver* web_rtc_peer_connection_add_transceiver(RTCPeerConnection&, MediaCapture::MediaStreamTrack* track, FlatPtr kind, Bindings::RTCRtpTransceiverDirection, ReadonlySpan<MediaCapture::MediaStream*> streams, DOM::RustFFI::HookException*);
RTCDataChannel* web_rtc_peer_connection_create_data_channel(RTCPeerConnection&, FlatPtr label, DataChannelInitABI const&, DOM::RustFFI::HookException*);
WebIDL::Promise* web_rtc_peer_connection_get_stats(RTCPeerConnection&, MediaCapture::MediaStreamTrack* selector);
}

static Optional<Utf16String> string_from_abi(FlatPtr const* string)
{
    if (!string)
        return {};
    return Utf16String::from_raw(*string);
}

template<typename T>
static Optional<T> value_from_abi(T const* value)
{
    if (!value)
        return {};
    return *value;
}

static RTCConfiguration configuration_from_abi(ConfigurationABI const& abi)
{
    RTCConfiguration configuration;
    for (auto const& server : abi.ice_servers) {
        Vector<Utf16String> entries;
        entries.ensure_capacity(server.urls.size());
        for (auto url : server.urls)
            entries.unchecked_append(Utf16String::from_raw(url));
        Variant<Utf16String, Vector<Utf16String>> urls = Utf16String {};
        if (server.urls_is_sequence)
            urls = move(entries);
        else
            urls = move(entries.first());
        configuration.ice_servers.append({
            .credential = string_from_abi(server.credential),
            .urls = move(urls),
            .username = string_from_abi(server.username),
        });
    }
    for (auto certificate : abi.certificates)
        configuration.certificates.append(*bit_cast<JS::Object*>(certificate));
    configuration.ice_transport_policy = abi.ice_transport_policy;
    configuration.bundle_policy = abi.bundle_policy;
    configuration.rtcp_mux_policy = abi.rtcp_mux_policy;
    configuration.ice_candidate_pool_size = abi.ice_candidate_pool_size;
    return configuration;
}

static GC::RootVector<GC::Ref<MediaCapture::MediaStream>> streams_from_abi(ReadonlySpan<MediaCapture::MediaStream*> abi)
{
    GC::RootVector<GC::Ref<MediaCapture::MediaStream>> streams;
    for (auto* stream : abi)
        streams.append(*stream);
    return streams;
}

Bindings::Wrappable* web_rtc_peer_connection_create(HTML::EnvironmentSettingsObject& settings_object, ConfigurationABI const& configuration, DOM::RustFFI::HookException* exception)
{
    auto connection = RTCPeerConnection::create_for_constructor(settings_object, configuration_from_abi(configuration));
    if (!DOM::completed_normally(*exception, connection))
        return nullptr;
    return connection.release_value().ptr();
}

WebIDL::Promise* web_rtc_peer_connection_create_offer(RTCPeerConnection& connection, bool ice_restart)
{
    RTCOfferOptions options;
    options.ice_restart = ice_restart;
    return connection.create_offer(options).ptr();
}

WebIDL::Promise* web_rtc_peer_connection_create_answer(RTCPeerConnection& connection)
{
    return connection.create_answer().ptr();
}

WebIDL::Promise* web_rtc_peer_connection_set_local_description(RTCPeerConnection& connection, Bindings::RTCSdpType const* type, FlatPtr sdp)
{
    return connection.set_local_description({ .sdp = Utf16String::from_raw(sdp), .type = value_from_abi(type) }).ptr();
}

WebIDL::Promise* web_rtc_peer_connection_set_remote_description(RTCPeerConnection& connection, Bindings::RTCSdpType type, FlatPtr sdp)
{
    return connection.set_remote_description({ .sdp = Utf16String::from_raw(sdp), .type = type }).ptr();
}

WebIDL::Promise* web_rtc_peer_connection_add_ice_candidate(RTCPeerConnection& connection, FlatPtr candidate, FlatPtr const* sdp_mid, u16 const* sdp_m_line_index, FlatPtr const* username_fragment)
{
    return connection.add_ice_candidate({
                                            .candidate = Utf16String::from_raw(candidate),
                                            .sdp_m_line_index = value_from_abi(sdp_m_line_index),
                                            .sdp_mid = string_from_abi(sdp_mid),
                                            .username_fragment = string_from_abi(username_fragment),
                                        })
        .ptr();
}

void web_rtc_peer_connection_get_configuration(RTCPeerConnection const& connection, void* steps_context, void (*steps)(void*, ConfigurationABI const&))
{
    auto const& configuration = connection.get_configuration();
    Vector<Vector<FlatPtr>> urls;
    Vector<Optional<FlatPtr>> usernames;
    Vector<Optional<FlatPtr>> credentials;
    for (auto const& server : configuration.ice_servers) {
        Vector<FlatPtr> server_urls;
        server.urls.visit(
            [&](Utf16String const& url) { server_urls.append(url.to_raw_leaked()); },
            [&](Vector<Utf16String> const& entries) {
                for (auto const& url : entries)
                    server_urls.append(url.to_raw_leaked());
            });
        urls.append(move(server_urls));
        usernames.append(server.username.map([](auto const& username) { return username.to_raw_leaked(); }));
        credentials.append(server.credential.map([](auto const& credential) { return credential.to_raw_leaked(); }));
    }
    Vector<IceServerABI> servers;
    for (size_t i = 0; i < configuration.ice_servers.size(); ++i) {
        servers.append({
            .urls = urls[i],
            .urls_is_sequence = configuration.ice_servers[i].urls.has<Vector<Utf16String>>(),
            .username = usernames[i].has_value() ? &*usernames[i] : nullptr,
            .credential = credentials[i].has_value() ? &*credentials[i] : nullptr,
        });
    }
    Vector<FlatPtr> certificates;
    for (auto const& certificate : configuration.certificates)
        certificates.append(bit_cast<FlatPtr>(certificate.ptr()));
    steps(steps_context, ConfigurationABI {
                             .ice_servers = servers,
                             .certificates = certificates,
                             .ice_transport_policy = configuration.ice_transport_policy,
                             .bundle_policy = configuration.bundle_policy,
                             .rtcp_mux_policy = configuration.rtcp_mux_policy,
                             .ice_candidate_pool_size = configuration.ice_candidate_pool_size,
                         });
}

bool web_rtc_peer_connection_set_configuration(RTCPeerConnection& connection, ConfigurationABI const& configuration, DOM::RustFFI::HookException* exception)
{
    return DOM::completed_normally(*exception, connection.set_configuration(configuration_from_abi(configuration)));
}

void web_rtc_peer_connection_list(RTCPeerConnection const& connection, RTCPeerConnectionList list_steps, void* list, void (*append)(void*, Bindings::RustInterfaceCell*))
{
    switch (list_steps) {
    case RTCPeerConnectionList::Senders:
        for (auto sender : connection.get_senders())
            append(list, sender.ptr());
        return;
    case RTCPeerConnectionList::Receivers:
        for (auto receiver : connection.get_receivers())
            append(list, receiver.ptr());
        return;
    case RTCPeerConnectionList::Transceivers:
        for (auto transceiver : connection.get_transceivers())
            append(list, transceiver.ptr());
        return;
    }
    VERIFY_NOT_REACHED();
}

RTCRtpSender* web_rtc_peer_connection_add_track(RTCPeerConnection& connection, MediaCapture::MediaStreamTrack& track, ReadonlySpan<MediaCapture::MediaStream*> streams, DOM::RustFFI::HookException* exception)
{
    auto sender = connection.add_track(track, streams_from_abi(streams));
    if (!DOM::completed_normally(*exception, sender))
        return nullptr;
    return sender.release_value().ptr();
}

bool web_rtc_peer_connection_remove_track(RTCPeerConnection& connection, RTCRtpSender& sender, DOM::RustFFI::HookException* exception)
{
    return DOM::completed_normally(*exception, connection.remove_track(sender));
}

RTCRtpTransceiver* web_rtc_peer_connection_add_transceiver(RTCPeerConnection& connection, MediaCapture::MediaStreamTrack* track, FlatPtr kind, Bindings::RTCRtpTransceiverDirection direction, ReadonlySpan<MediaCapture::MediaStream*> streams, DOM::RustFFI::HookException* exception)
{
    Variant<GC::Ref<MediaCapture::MediaStreamTrack>, Utf16String> track_or_kind = Utf16String {};
    if (track)
        track_or_kind = GC::Ref { *track };
    else
        track_or_kind = Utf16String::from_raw(kind);
    auto transceiver = connection.add_transceiver(track_or_kind, { .direction = direction, .streams = streams_from_abi(streams) });
    if (!DOM::completed_normally(*exception, transceiver))
        return nullptr;
    return transceiver.release_value().ptr();
}

RTCDataChannel* web_rtc_peer_connection_create_data_channel(RTCPeerConnection& connection, FlatPtr label, DataChannelInitABI const& options, DOM::RustFFI::HookException* exception)
{
    auto channel = connection.create_data_channel(Utf16String::from_raw(label),
        {
            .ordered = options.ordered,
            .max_packet_life_time = value_from_abi(options.max_packet_life_time),
            .max_retransmits = value_from_abi(options.max_retransmits),
            .protocol = Utf16String::from_raw(options.protocol),
            .negotiated = options.negotiated,
            .id = value_from_abi(options.id),
        });
    if (!DOM::completed_normally(*exception, channel))
        return nullptr;
    return channel.release_value().ptr();
}

WebIDL::Promise* web_rtc_peer_connection_get_stats(RTCPeerConnection& connection, MediaCapture::MediaStreamTrack* selector)
{
    return connection.get_stats(selector).ptr();
}

}
