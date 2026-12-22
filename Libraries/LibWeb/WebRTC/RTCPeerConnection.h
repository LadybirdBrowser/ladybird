/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/RootVector.h>
#include <LibJS/Forward.h>
#include <LibMedia/Forward.h>
#include <LibWeb/Bindings/Forward.h>
#include <LibWeb/Bindings/MediaStreamTrack.h>
#include <LibWeb/Bindings/RTCPeerConnection.h>
#include <LibWeb/Bindings/RTCRtpTransceiver.h>
#include <LibWeb/Bindings/RTCSessionDescription.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaClient/AudioDecoder.h>
#include <LibWeb/MediaClient/RemoteAudioEncoder.h>
#include <LibWeb/MediaClient/StreamFormatTracker.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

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
    void stop_sender(RTCRtpSender&);

    GC::Ref<WebIDL::Promise> get_stats(GC::Ptr<MediaCapture::MediaStreamTrack>);

    void close();
    void close_for_document_destruction();
    void on_helper_died();

    u64 pc_id() const { return m_pc_id; }

    // Inbound IPC event hooks (called by WebRTCAgent's dispatch).
    void on_stats_received(u64 request_id, String reports, String error);
    void on_signaling_state_event(String state);
    void on_connection_state_event(String state);
    void on_ice_gathering_state_event(String state);
    void on_ice_connection_state_event(String state);
    void on_ice_candidate_received(Optional<String> candidate, Optional<String> sdp_mid, Optional<u32> sdp_mline_index);
    void on_ice_candidate_error_received(Optional<String> address, Optional<u16> port, String url, u16 error_code, String error_text);
    void on_negotiation_needed_received();
    void on_remote_track_added(u64 receiver_id, u64 transceiver_id, String kind, Vector<String> stream_ids);
    void on_remote_track_ended(u64 receiver_id);
    void on_encoded_audio_frame_received(u64 receiver_id, u32 ssrc, Vector<u32> csrcs, Optional<u8> audio_level, Vector<u8> csrc_levels, u32 rtp_timestamp, u16 sequence_number, u8 payload_type, ByteBuffer payload);
    void on_encoded_video_frame_received(u64 receiver_id, u32 ssrc, Vector<u32> csrcs, u32 rtp_timestamp, u8 payload_type, String codec, bool is_key_frame, ByteBuffer payload);
    void on_sender_track_ready(u64 sender_id, u32 ssrc);
    void on_video_sender_codec(u64 sender_id, String codec, u8 payload_type);
    void on_key_frame_requested(u64 sender_id);
    void on_create_offer_result_received(u64 request_id, bool ok, String sdp_type, String sdp, String error_kind, String error_message);
    void on_create_answer_result_received(u64 request_id, bool ok, String sdp_type, String sdp, String error_kind, String error_message);
    void on_set_local_description_result_received(u64 request_id, bool ok, String error_kind, String error_message, Vector<WebRTCClient::TransceiverState>);
    void on_set_remote_description_result_received(u64 request_id, bool ok, String error_kind, String error_message, Vector<WebRTCClient::TransceiverState>);
    void on_add_ice_candidate_result_received(u64 request_id, bool ok, String error_kind, String error_message);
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
    HashMap<u64, GC::Root<WebIDL::Promise>> m_pending_void_requests;
    HashMap<u64, GC::Root<WebIDL::Promise>> m_pending_description_requests;

    HashMap<String, GC::Ref<MediaCapture::MediaStream>> m_remote_streams;
    HashMap<u64, GC::Ref<RTCRtpReceiver>> m_remote_receivers_by_id;

public:
    GC::Ptr<MediaCapture::MediaStream> find_or_create_remote_stream_for_msid(String const&);

    // Start capturing audio only once there is a sender to feed.
    void on_sender_track_changed(RTCRtpSender&);
    void on_sender_transform_changed(RTCRtpSender&);

private:
    struct PendingDescription {
        Bindings::RTCSdpType type;
        Utf16String sdp;
        bool is_local;
    };
    HashMap<u64, PendingDescription> m_pending_description_payloads;
    bool is_setting_local_description() const;
    void settle_local_description(u64 request_id, bool ok, String const& error_message);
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

    // Times received media by its RTP timestamps, which keep its frames as far apart as they were captured, from the
    // frame that arrived soonest after it was sent.
    class ReceivedMediaTiming {
    public:
        MonotonicTime capture_time_of(u32 rtp_timestamp, u32 clock_rate, MonotonicTime arrived_at);

    private:
        // RTP timestamps wrap around every 13 hours or so, and are counted on from the first one received.
        Optional<u32> m_last_rtp_timestamp;
        i64 m_elapsed_rtp_ticks { 0 };
        i64 m_anchor_rtp_ticks { 0 };
        MonotonicTime m_anchor_time;
    };

    // Decoded audio goes to the receiver's track, and from there to whatever consumes it: media elements,
    // WebAudio, or another peer connection.
    struct ReceiverAudioDecoder {
        Media::CodecID codec { Media::CodecID::Unknown };
        NonnullOwnPtr<MediaClient::AudioDecoder> decoder;
        ReceivedMediaTiming timing;
    };
    HashMap<u64, ReceiverAudioDecoder> m_receiver_audio_decoders;
    Vector<float> m_decoded_audio_scratch;
    void feed_decoded_audio(u64 receiver_id, u32 ssrc, u8 payload_type, ByteBuffer payload, u32 rtp_timestamp);

    // Received video stays encoded on its way to the receiver's track, and is decoded by whatever plays the track.
    struct ReceivedVideo {
        ReceivedMediaTiming timing;
        // Frames are numbered as they arrive. Each one but a key frame needs the one before it, so when a transform
        // doesn't hand a frame back, the ones after it are of no use until the next key frame.
        u64 next_frame_id { 0 };
        Optional<u64> last_delivered_frame_id;
        // A request for a key frame can be lost, so it is made again for as long as none comes.
        Optional<MonotonicTime> last_key_frame_request_time;
    };
    HashMap<u64, ReceivedVideo> m_received_video;
    HashTable<u64> m_receivers_with_undeliverable_video;
    // The transform whose written frames go to each receiver ID. A receiver can be given another source under another
    // ID while its transform keeps going, and the transform's frames then go to that one.
    HashMap<u64, GC::Weak<RTCRtpScriptTransform>> m_script_transforms_writing_to_receiver;
    // The SSRC that each receiver ID's audio comes under, which tells the audio a transform hands back after the
    // receiver was given another source from the new source's.
    HashMap<u64, u32> m_receiver_audio_ssrcs;
    void deliver_frames_written_by(RTCRtpScriptTransform&, u64 receiver_id, Function<void(RTCPeerConnection&, u64 receiver_id, EncodedFrame)>);
    void deliver_received_video_frame(u64 receiver_id, EncodedFrame);

    struct OutgoingAudioPipeline {
        AK_ALLOC_WITH_KMALLOC;

        explicit OutgoingAudioPipeline(NonnullRefPtr<OutgoingAudioSender>);
        ~OutgoingAudioPipeline();

        NonnullRefPtr<OutgoingAudioSender> sender;
        OwnPtr<MediaCapture::AudioTrackSource::Subscription> subscription;
        OwnPtr<MediaClient::RemoteAudioEncoder> encoder;
    };
    HashMap<u64, NonnullOwnPtr<OutgoingAudioPipeline>> m_outgoing_audio_pipelines;
    HashTable<u64> m_requested_senders;
    HashTable<u64> m_ready_senders;
    void start_outgoing_audio_for_sender(GC::Ref<RTCRtpSender>);
    void update_route_of_outgoing_audio(RTCRtpSender&);
    void on_outgoing_encrypted_video_frame(u64 sender_id, EncodedFrame);

    // The codec that each video sender was told to send in, and the payload type it goes out under.
    struct SentVideoCodec {
        Media::CodecID codec { Media::CodecID::Unknown };
        u8 payload_type { 0 };
    };

    // A sender's video comes from its track already encoded, and goes out as it comes, by way of the sender's
    // transform if it has one.
    struct OutgoingVideo {
        RefPtr<MediaCapture::VideoFrameSink> sink;
        GC::Ptr<MediaCapture::MediaStreamTrack> track;
        // Frames are stamped with how long after the first one they were captured.
        Optional<MonotonicTime> first_captured_at;
        u64 next_frame_id { 0 };
        u16 next_sequence_number { 0 };
        // The backend moves its clock on by a duration after each frame, which is the time from the frame before.
        Optional<u32> last_sent_rtp_timestamp;
        SentVideoCodec codec;
        bool has_warned_about_codec { false };
        u64 pipeline { 0 };
        // Follows the track's key frames for the size of their pictures, which black frames are sent at.
        OwnPtr<MediaClient::StreamFormatTracker> key_frame_format_tracker;
        // While the track's output is disabled, or the track has ended, black frames are sent instead of its own. The
        // encoder starts once there is a size to send them at.
        bool sends_black { false };
        RefPtr<MediaCapture::VideoTrackEncoder> black_frame_encoder;
    };
    HashMap<u64, OutgoingVideo> m_outgoing_video;
    u64 m_next_outgoing_video_pipeline { 1 };
    HashMap<u64, SentVideoCodec> m_sender_video_codecs;
    GC::Ptr<RTCRtpSender> find_sender(u64 sender_id) const;
    void start_outgoing_video_for_sender(GC::Ref<RTCRtpSender>);
    void stop_outgoing_video_for_sender(u64 sender_id);
    void route_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const&);
    void send_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const&);
    void update_black_video_for_sender(u64 sender_id);
    static void request_key_frame_for_outgoing_video(OutgoingVideo&);
};

}
