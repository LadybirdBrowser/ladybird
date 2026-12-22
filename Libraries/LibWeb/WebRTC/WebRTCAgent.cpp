/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/WebRTC/IncomingAudioThread.h>
#include <LibWeb/WebRTC/RTCDataChannel.h>
#include <LibWeb/WebRTC/RTCPeerConnection.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>

namespace Web::WebRTC {

static NeverDestroyed<WebRTCAgent::TransportFactory> s_transport_factory;

void WebRTCAgent::set_transport_factory(TransportFactory factory)
{
    *s_transport_factory = move(factory);
}

WebRTCAgent& WebRTCAgent::the()
{
    static auto& s_agent = *new WebRTCAgent;
    return s_agent;
}

bool WebRTCAgent::is_ready()
{
    ensure_client();
    return m_client;
}

WebRTCClient::Client* WebRTCAgent::client()
{
    ensure_client();
    return m_client.ptr();
}

void WebRTCAgent::register_peer_connection(u64 pc_id, GC::Ref<RTCPeerConnection> pc)
{
    m_peer_connections.set(pc_id, pc);
}

GC::Ptr<RTCPeerConnection> WebRTCAgent::find_peer_connection(u64 pc_id)
{
    if (auto connection = m_peer_connections.get(pc_id); connection.has_value())
        return connection->ptr();
    return nullptr;
}

void WebRTCAgent::unregister_peer_connection(u64 pc_id)
{
    m_peer_connections.remove(pc_id);
}

void WebRTCAgent::register_data_channel(u64 channel_id, GC::Ref<RTCDataChannel> channel)
{
    m_data_channels.set(channel_id, channel);
}

void WebRTCAgent::unregister_data_channel(u64 channel_id)
{
    m_data_channels.remove(channel_id);
}

void WebRTCAgent::close_connections_for_global(DOM::EventTarget& global)
{
    auto connections = m_peer_connections;
    for (auto& [_, connection] : connections) {
        if (connection->relevant_global_impl().ptr() == &global)
            connection->close_for_document_destruction();
    }
}

void WebRTCAgent::ensure_client()
{
    if (m_client || m_attempted_to_launch)
        return;
    m_attempted_to_launch = true;
    ScopeGuard reset_attempt = [&] { m_attempted_to_launch = false; };

    if (!*s_transport_factory) {
        dbgln("WebRTCAgent: No way to reach a WebRTCClient in this process");
        return;
    }
    auto transport = (*s_transport_factory)();
    if (transport.is_error()) {
        dbgln("WebRTCAgent: Unable to connect to a WebRTCClient: {}", transport.error());
        return;
    }

    auto received_audio_writer = start_incoming_audio_thread();
    if (received_audio_writer.is_error()) {
        dbgln("WebRTCAgent: Unable to receive audio from a WebRTCClient: {}", received_audio_writer.error());
        return;
    }

    m_client = adopt_ref(*new WebRTCClient::Client(transport.release_value()));
    wire_event_handlers();
    m_client->async_set_received_audio_writer(received_audio_writer.release_value());
    // The helper has no resolver of its own, so that its lookups follow the browser's DNS settings like any other.
    m_client->on_resolve_host = [client = m_client.ptr()](u64 request_id, String host) {
        // NB: A lookup carries no site's state, so it goes to the RequestServer with no site.
        auto request_client = ResourceLoader::the().request_client_for_top_level_site({});
        if (!request_client) {
            client->async_resolved_host(request_id, {});
            return;
        }
        request_client->resolve_host(host.to_byte_string(), Requests::RequestClient::HostCacheUse::Normal, [client = NonnullRefPtr { *client }, request_id](Vector<ByteString> addresses, ByteString) {
            if (!client->is_open())
                return;
            Vector<String> resolved;
            for (auto const& address : addresses)
                resolved.append(MUST(String::from_byte_string(address)));
            client->async_resolved_host(request_id, resolved);
        });
    };
    m_client->on_death = [this] {
        m_client = nullptr;
        m_attempted_to_launch = false;
        auto connections = m_peer_connections;
        for (auto& [_, connection] : connections)
            connection->on_helper_died();
    };
}

#define ROUTE_PC_EVENT(slot, method)                                 \
    m_client->slot = [this](u64 pc_id, auto&&... args) {             \
        if (auto pc = m_peer_connections.get(pc_id); pc.has_value()) \
            (*pc)->method(forward<decltype(args)>(args)...);         \
    };

void WebRTCAgent::wire_event_handlers()
{
    ROUTE_PC_EVENT(on_stats_result, on_stats_received);
    ROUTE_PC_EVENT(on_signaling_state_change, on_signaling_state_event);
    ROUTE_PC_EVENT(on_connection_state_change, on_connection_state_event);
    ROUTE_PC_EVENT(on_ice_gathering_state_change, on_ice_gathering_state_event);
    ROUTE_PC_EVENT(on_ice_connection_state_change, on_ice_connection_state_event);
    ROUTE_PC_EVENT(on_ice_candidate_event, on_ice_candidate_received);
    ROUTE_PC_EVENT(on_ice_candidate_error_event, on_ice_candidate_error_received);
    ROUTE_PC_EVENT(on_negotiation_needed_event, on_negotiation_needed_received);
    ROUTE_PC_EVENT(on_track_event, on_remote_track_added);
    ROUTE_PC_EVENT(on_track_ended_event, on_remote_track_ended);
    ROUTE_PC_EVENT(on_encoded_video_frame_event, on_encoded_video_frame_received);
    ROUTE_PC_EVENT(on_audio_track_added_event, on_sender_track_ready);
    ROUTE_PC_EVENT(on_video_track_added_event, on_sender_track_ready);
    ROUTE_PC_EVENT(on_video_sender_codec_event, on_video_sender_codec);
    ROUTE_PC_EVENT(on_key_frame_requested_event, on_key_frame_requested);
    ROUTE_PC_EVENT(on_create_offer_completion, on_create_offer_result_received);
    ROUTE_PC_EVENT(on_create_answer_completion, on_create_answer_result_received);
    ROUTE_PC_EVENT(on_set_local_description_completion, on_set_local_description_result_received);
    ROUTE_PC_EVENT(on_set_remote_description_completion, on_set_remote_description_result_received);
    ROUTE_PC_EVENT(on_add_ice_candidate_completion, on_add_ice_candidate_result_received);
    ROUTE_PC_EVENT(on_data_channel_event, on_remote_data_channel_received);

    m_client->on_data_channel_open_event = [this](u64 channel_id) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->transport_event(RTCDataChannel::TransportEvent::Open);
    };
    m_client->on_data_channel_closing_event = [this](u64 channel_id) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->transport_event(RTCDataChannel::TransportEvent::Closing);
    };
    m_client->on_data_channel_closed_event = [this](u64 channel_id) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->transport_event(RTCDataChannel::TransportEvent::Closed);
        m_data_channels.remove(channel_id);
    };
    m_client->on_data_channel_error_event = [this](u64 channel_id, String) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->transport_event(RTCDataChannel::TransportEvent::Error);
    };
    m_client->on_data_channel_buffered_amount_low_event = [this](u64 channel_id) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->transport_event(RTCDataChannel::TransportEvent::BufferedAmountLow);
    };
    m_client->on_data_channel_message_text_event = [this](u64 channel_id, String text) {
        if (auto channel = m_data_channels.get(channel_id); channel.has_value())
            (*channel)->message_received(text.bytes(), true, nullptr);
    };
    m_client->on_data_channel_message_binary_event = [this](u64 channel_id, ByteBuffer bytes) {
        auto channel = m_data_channels.get(channel_id);
        if (!channel.has_value())
            return;
        // NB: A Blob takes the bytes over, where an ArrayBuffer copies them.
        if ((*channel)->binary_type_is_blob())
            (*channel)->message_received({}, false, FileAPI::Blob::create(move(bytes), String {}));
        else
            (*channel)->message_received(bytes, false, nullptr);
    };
}

#undef ROUTE_PC_EVENT

}
