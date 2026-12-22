/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/RootVector.h>
#include <LibIPC/ReplyScope.h>
#include <LibJS/Forward.h>
#include <LibMedia/Forward.h>
#include <LibWeb/Bindings/Forward.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/Bindings/MediaStreamTrack.h>
#include <LibWebCommon/Bindings/RTCPeerConnection.h>
#include <LibWebCommon/Bindings/RTCRtpTransceiver.h>
#include <LibWebCommon/Bindings/RTCSessionDescription.h>

namespace WebRTCClient {

struct TransceiverState;

}

namespace Web::WebRTC {

class RTCDataChannel;
class RTCRtpReceiver;
class RTCRtpSender;
class RTCRtpTransceiver;
class RTCSctpTransport;
class RTCSessionDescription;

struct RTCIceServer {
    Variant<Utf16String, Vector<Utf16String>> urls;
    Optional<Utf16String> username;
    Optional<Utf16String> credential;
};

struct RTCConfiguration {
    Vector<RTCIceServer> ice_servers;
    Bindings::RTCIceTransportPolicy ice_transport_policy { Bindings::RTCIceTransportPolicy::All };
    Bindings::RTCBundlePolicy bundle_policy { Bindings::RTCBundlePolicy::Balanced };
    Bindings::RTCRtcpMuxPolicy rtcp_mux_policy { Bindings::RTCRtcpMuxPolicy::Require };
    GC::RootVector<GC::Ref<JS::Object>> certificates;
    u8 ice_candidate_pool_size { 0 };
};

struct RTCOfferOptions {
    GC_HOLDS_NO_CELL_EDGES;

    bool ice_restart { false };
};

struct RTCSessionDescriptionInit {
    GC_HOLDS_NO_CELL_EDGES;

    Bindings::RTCSdpType type;
    Utf16String sdp;
};

struct RTCLocalSessionDescriptionInit {
    GC_HOLDS_NO_CELL_EDGES;

    Optional<Bindings::RTCSdpType> type;
    Utf16String sdp;
};

struct RTCIceCandidateInit {
    GC_HOLDS_NO_CELL_EDGES;

    Utf16String candidate;
    Optional<Utf16String> sdp_mid;
    Optional<u16> sdp_m_line_index;
    Optional<Utf16String> username_fragment;
};

struct RTCDataChannelInit {
    bool ordered { true };
    Optional<u16> max_packet_life_time;
    Optional<u16> max_retransmits;
    Utf16String protocol;
    bool negotiated { false };
    Optional<u16> id;
};

struct RTCRtpTransceiverInit {
    Bindings::RTCRtpTransceiverDirection direction;
    GC::RootVector<GC::Ref<MediaCapture::MediaStream>> streams;
};

class RTCPeerConnection final : public DOM::EventTarget {
    WEB_WRAPPABLE(RTCPeerConnection, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(RTCPeerConnection);

public:
    static WebIDL::ExceptionOr<GC::Ref<RTCPeerConnection>> create_for_constructor(HTML::EnvironmentSettingsObject&, RTCConfiguration const& = {});

    virtual void finalize() override;

    HTML::EnvironmentSettingsObject& relevant_settings_object() const;
    virtual GC::Ptr<Bindings::Wrappable> relevant_global_impl() const override { return m_global_object; }

    Bindings::RTCSignalingState signaling_state() const { return m_signaling_state; }
    Bindings::RTCIceGatheringState ice_gathering_state() const { return m_ice_gathering_state; }
    Bindings::RTCIceConnectionState ice_connection_state() const { return m_ice_connection_state; }
    Bindings::RTCPeerConnectionState connection_state() const { return m_connection_state; }
    bool is_closed() const { return m_is_closed; }

    GC::RootVector<GC::Ref<RTCRtpTransceiver>> collect_transceivers() const;
    void update_negotiation_needed_flag();

    GC::Ref<WebIDL::Promise> create_offer(RTCOfferOptions const&);
    GC::Ref<WebIDL::Promise> create_an_offer();
    RTCConfiguration const& get_configuration() const { return m_configuration; }
    WebIDL::ExceptionOr<void> set_configuration(RTCConfiguration const&);
    void restart_ice();
    bool m_restart_ice { false };
    GC::Ref<WebIDL::Promise> create_answer();
    GC::Ref<WebIDL::Promise> create_an_answer();
    GC::Ref<WebIDL::Promise> set_local_description(RTCLocalSessionDescriptionInit const&);
    GC::Ref<WebIDL::Promise> set_remote_description(RTCSessionDescriptionInit const&);
    GC::Ref<WebIDL::Promise> add_ice_candidate(RTCIceCandidateInit const&);

    GC::Ref<WebIDL::Promise> set_a_local_description(Bindings::RTCSdpType, Utf16String const& sdp);
    GC::Ref<WebIDL::Promise> set_a_remote_description(RTCSessionDescriptionInit const&);

    GC::Ptr<RTCSessionDescription> local_description() const;
    GC::Ptr<RTCSessionDescription> current_local_description() const { return m_current_local_description; }
    GC::Ptr<RTCSessionDescription> pending_local_description() const { return m_pending_local_description; }
    GC::Ptr<RTCSessionDescription> remote_description() const;
    GC::Ptr<RTCSessionDescription> current_remote_description() const { return m_current_remote_description; }
    GC::Ptr<RTCSessionDescription> pending_remote_description() const { return m_pending_remote_description; }

    GC::RootVector<GC::Ref<RTCRtpSender>> get_senders() const { return collect_senders(); }
    GC::RootVector<GC::Ref<RTCRtpReceiver>> get_receivers() const;
    GC::RootVector<GC::Ref<RTCRtpTransceiver>> get_transceivers() const { return collect_transceivers(); }

    WebIDL::ExceptionOr<GC::Ref<RTCRtpSender>> add_track(GC::Ref<MediaCapture::MediaStreamTrack>, GC::RootVector<GC::Ref<MediaCapture::MediaStream>> const&);
    WebIDL::ExceptionOr<GC::Ref<RTCRtpTransceiver>> add_transceiver(Variant<GC::Ref<MediaCapture::MediaStreamTrack>, Utf16String> const& track_or_kind, RTCRtpTransceiverInit const&);
    GC::Ptr<RTCSctpTransport> sctp() const { return m_sctp; }
    WebIDL::ExceptionOr<GC::Ref<RTCDataChannel>> create_data_channel(Utf16String const& label, RTCDataChannelInit const&);

    GC::RootVector<GC::Ref<RTCRtpSender>> collect_senders() const;
    WebIDL::ExceptionOr<void> remove_track(GC::Ref<RTCRtpSender>);

    GC::Ref<WebIDL::Promise> get_stats(GC::Ptr<MediaCapture::MediaStreamTrack>);

    void close();
    void close_for_document_destruction();
    void on_helper_died();

    u64 pc_id() const { return m_pc_id; }
    PeerConnectionMedia& media() const { return m_media; }

    // Inbound IPC event hooks (called by WebRTCAgent's dispatch).
    void on_signaling_state_event(String state);
    void on_connection_state_event(String state);
    void on_ice_gathering_state_event(String state);
    void on_ice_connection_state_event(String state);
    void on_ice_candidate_received(Optional<String> candidate, Optional<String> sdp_mid, Optional<u32> sdp_mline_index);
    void on_ice_candidate_error_received(Optional<String> address, Optional<u16> port, String url, u16 error_code, String error_text);
    void on_negotiation_needed_received();
    void on_remote_track_added(u64 receiver_id, u64 transceiver_id, String kind, Vector<String> stream_ids);
    void on_remote_track_ended(u64 receiver_id);
    void on_remote_data_channel_received(u64 channel_id, String label, bool ordered, Optional<u16> max_packet_life_time, Optional<u16> max_retransmits, String protocol, bool negotiated, Optional<u16> id);

private:
    explicit RTCPeerConnection(GC::Ref<DOM::EventTarget> relevant_global_object, RTCConfiguration);

    virtual void visit_edges(Cell::Visitor&) override;

    void close_the_connection_algorithm(bool disappear);
    GC::Ref<WebIDL::Promise> chain_operation(GC::Ref<WebIDL::ReactionSteps>);
    GC::Ptr<WebIDL::Promise> m_last_operation;
    GC::Ref<WebIDL::Promise> create_offer_impl(RTCOfferOptions const&);
    GC::Ref<WebIDL::Promise> create_answer_impl();
    GC::Ref<WebIDL::Promise> set_local_description_impl(RTCLocalSessionDescriptionInit const&);
    GC::Ref<WebIDL::Promise> set_remote_description_impl(RTCSessionDescriptionInit const&);
    GC::Ref<WebIDL::Promise> add_ice_candidate_impl(RTCIceCandidateInit const&);

    // The global this connection was created for; used to recover the realm for
    // promise/event work triggered by IPC.
    GC::Ref<DOM::EventTarget> m_global_object;

    RTCConfiguration m_configuration;

    // [[SignalingState]]
    Bindings::RTCSignalingState m_signaling_state { Bindings::RTCSignalingState::Stable };
    // [[IceGatheringState]]
    Bindings::RTCIceGatheringState m_ice_gathering_state { Bindings::RTCIceGatheringState::New };
    // [[IceConnctionState]]
    Bindings::RTCIceConnectionState m_ice_connection_state { Bindings::RTCIceConnectionState::New };
    // [[ConnctionState]]
    Bindings::RTCPeerConnectionState m_connection_state { Bindings::RTCPeerConnectionState::New };
    // [[IsClosed]]
    bool m_is_closed { false };
    bool m_set_local_description_was_called { false };
    // [[SctpTransport]]
    GC::Ptr<RTCSctpTransport> m_sctp;
    // [[Transceivers]]
    Vector<GC::Ref<RTCRtpTransceiver>> m_transceivers;
    // [[DataChannels]]
    Vector<GC::Ref<RTCDataChannel>> m_data_channels;
    HashMap<u64, GC::Ref<RTCDataChannel>> m_data_channels_by_id;
    // [[LastCreatedOffer]]
    Utf16String m_last_created_offer;
    u64 m_pc_id { 0 };
    GC::Ref<PeerConnectionMedia> m_media;
    IPC::ReplyScope m_operations;

    HashMap<String, GC::Ref<MediaCapture::MediaStream>> m_remote_streams;

public:
    GC::Ptr<MediaCapture::MediaStream> find_or_create_remote_stream_for_msid(String const&);

private:
    bool m_setting_local_description { false };
    bool m_setting_remote_description { false };
    enum class DescriptionSide { Local,
        Remote };
    void settle_description(WebIDL::Promise&, DescriptionSide, Bindings::RTCSdpType, Utf16String const&, Optional<String> const& error);
    void apply_held_signaling_state();
    void update_transceivers(Vector<WebRTCClient::TransceiverState> const&);
    static void apply_transceiver_state(RTCRtpTransceiver&, WebRTCClient::TransceiverState const&);
    // Where the transceivers that a remote description made stand, until their tracks make them known here.
    HashMap<u64, WebRTCClient::TransceiverState> m_states_of_unknown_transceivers;
    // ICE events the helper sent before the local description they follow was set; see on_ice_candidate_received().
    Vector<Function<void()>> m_held_ice_events;
    Optional<Bindings::RTCSignalingState> m_held_signaling_state;
    // [[LastCreatedAnswer]]
    Utf16String m_last_created_answer;
    // [[CurrentLocalDescription]]
    GC::Ptr<RTCSessionDescription> m_current_local_description;
    // [[PendingLocalDescription]]
    GC::Ptr<RTCSessionDescription> m_pending_local_description;
    // [[CurrentRemoteDescription]]
    GC::Ptr<RTCSessionDescription> m_current_remote_description;
    // [[PendingRemoteDescription]]
    GC::Ptr<RTCSessionDescription> m_pending_remote_description;
};

}
