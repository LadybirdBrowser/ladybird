/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/BlackVideoSource.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/WebRTC/FrameSourceLog.h>
#include <LibWeb/WebRTC/HelperConnection.h>
#include <LibWeb/WebRTC/IncomingAudioReceiver.h>
#include <LibWeb/WebRTC/IncomingAudioThread.h>
#include <LibWeb/WebRTC/OutgoingAudioSender.h>
#include <LibWeb/WebRTC/PeerConnectionMedia.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(PeerConnectionMedia);

static constexpr u32 VIDEO_CLOCK_RATE = 90'000;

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

static Vector<StringView> sendable_video_codecs()
{
    Vector<StringView> codecs;
    for (auto codec : MediaCapture::VideoTrackEncoder::supported_codecs()) {
        if (auto name = name_of_video_codec(codec); !name.is_empty())
            codecs.append(name);
    }
    return codecs;
}

extern "C" {
// Called by Bindings/Rust/src/web_rtc/peer_connection_media.rs.
PeerConnectionMedia* web_rtc_peer_connection_media_create(HTML::EnvironmentSettingsObject&, u64 pc_id);
void web_rtc_peer_connection_media_close(PeerConnectionMedia&);
void web_rtc_peer_connection_media_on_sender_track_changed(PeerConnectionMedia&, RTCRtpSender&);
void web_rtc_peer_connection_media_on_sender_transform_changed(PeerConnectionMedia&, RTCRtpSender&);
void web_rtc_peer_connection_media_stop_sender(PeerConnectionMedia&, RTCRtpSender&);
void web_rtc_peer_connection_media_request_key_frames_for_all_outgoing_video(PeerConnectionMedia&);
void web_rtc_peer_connection_media_start_receiving(PeerConnectionMedia&, u64 receiver_id, RTCRtpReceiver&);
RTCRtpReceiver* web_rtc_peer_connection_media_stop_receiving(PeerConnectionMedia&, u64 receiver_id);
void web_rtc_peer_connection_media_on_sender_track_ready(PeerConnectionMedia&, u64 sender_id, u32 ssrc);
void web_rtc_peer_connection_media_on_video_sender_codec(PeerConnectionMedia&, u64 sender_id, ReadonlyBytes codec, u8 payload_type);
void web_rtc_peer_connection_media_on_key_frame_requested(PeerConnectionMedia&, u64 sender_id);
void web_rtc_peer_connection_media_on_encoded_video_frame_received(PeerConnectionMedia&, u64 receiver_id, u32 ssrc, ReadonlySpan<u32> csrcs, u32 rtp_timestamp, u8 payload_type, ReadonlyBytes codec, bool is_key_frame, ReadonlyBytes payload);
void web_rtc_peer_connection_media_decoded_video_frames(PeerConnectionMedia const&, u32 ssrc, u64* frames, u64* key_frames);
}

GC::Ref<PeerConnectionMedia> PeerConnectionMedia::create(DOM::EventTarget& relevant_global_object, u64 pc_id)
{
    return GC::Heap::the().allocate<PeerConnectionMedia>(relevant_global_object, pc_id);
}

PeerConnectionMedia::PeerConnectionMedia(DOM::EventTarget& relevant_global_object, u64 pc_id)
    : m_relevant_global_object(relevant_global_object)
    , m_pc_id(pc_id)
{
}

PeerConnectionMedia::~PeerConnectionMedia() = default;

void PeerConnectionMedia::finalize()
{
    if (!m_is_closed)
        stop_routing_all_incoming_audio();
    Base::finalize();
}

void PeerConnectionMedia::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_relevant_global_object);
    visitor.visit(m_requested_senders);
    visitor.visit(m_receivers_by_id);
    for (auto& [_, video] : m_outgoing_video)
        visitor.visit(video.track);
}

void PeerConnectionMedia::close()
{
    m_is_closed = true;
    m_outgoing_audio_pipelines.clear();
    for (auto sender_id : m_outgoing_video.keys())
        stop_outgoing_video_for_sender(sender_id);
    m_sender_video_codecs.clear();
    stop_routing_all_incoming_audio();
    m_received_video.clear();
    m_script_transforms_writing_to_receiver.clear();
}

GC::Ptr<RTCRtpSender> PeerConnectionMedia::find_sender(u64 sender_id) const
{
    if (auto sender = m_requested_senders.get(sender_id); sender.has_value())
        return *sender;
    return nullptr;
}

void PeerConnectionMedia::on_sender_track_changed(RTCRtpSender& sender)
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
    m_requested_senders.set(sender_id, sender);
    auto helper = HelperConnection::existing();
    if (!helper.has_value())
        return;
    if (track->is_audio())
        helper->add_audio_track(m_pc_id, sender_id);
    else
        helper->add_video_track(m_pc_id, sender_id, sendable_video_codecs());
}

// The backend has given a sender what it sends through, and says which SSRC that goes out under.
void PeerConnectionMedia::on_sender_track_ready(u64 sender_id, u32 ssrc)
{
    if (m_is_closed)
        return;
    auto sender = find_sender(sender_id);
    if (!sender) {
        dbgln_if(WEBRTC_DEBUG, "PeerConnectionMedia: on_sender_track_ready for unknown sender_id={}", sender_id);
        return;
    }
    sender->set_ssrc(ssrc);
    if (auto pipeline = m_outgoing_audio_pipelines.get(sender_id); pipeline.has_value())
        pipeline.value()->sender->set_ssrc(ssrc);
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

void PeerConnectionMedia::on_sender_transform_changed(RTCRtpSender& sender)
{
    update_route_of_outgoing_audio(sender);
    auto script_transform = sender.script_transform();
    if (!script_transform)
        return;
    auto sender_id = sender.sender_id();
    if (script_transform->has_frame_written_callback())
        return;
    script_transform->set_on_frame_written([self = GC::Weak { *this }, sender_id](EncodedFrame frame) {
        if (self)
            self->on_outgoing_encrypted_video_frame(sender_id, move(frame));
    });
}

void PeerConnectionMedia::stop_sender(RTCRtpSender& sender)
{
    auto id = sender.sender_id();
    m_outgoing_audio_pipelines.remove(id);
    stop_outgoing_video_for_sender(id);
    if (m_requested_senders.contains(id)) {
        if (auto helper = HelperConnection::existing(); helper.has_value())
            helper->remove_track(m_pc_id, id);
    }
    m_requested_senders.remove(id);
    m_ready_senders.remove(id);
}

void PeerConnectionMedia::start_outgoing_video_for_sender(GC::Ref<RTCRtpSender> sender)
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
    // The sink is given the track's recent frames as it is added, so a disabled track must be sending black first.
    update_black_video_for_sender(sender_id);
    track->media().add_video_sink(sink);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
void PeerConnectionMedia::update_black_video_for_sender(u64 sender_id)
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

void PeerConnectionMedia::stop_outgoing_video_for_sender(u64 sender_id)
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

void PeerConnectionMedia::route_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const& frame)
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
            dbgln("PeerConnectionMedia: Not sending a track's video, which is in {} and would have to be in {}", frame.codec_id, video->codec.codec);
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

void PeerConnectionMedia::send_outgoing_video_frame(u64 sender_id, MediaCapture::EncodedVideoFrame const& frame)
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
        on_outgoing_encrypted_video_frame(sender_id, move(encoded_frame));
}

// Hands the backend a video frame that is ready for the wire: encoded, and transformed if the sender has a transform.
void PeerConnectionMedia::on_outgoing_encrypted_video_frame(u64 sender_id, EncodedFrame frame)
{
    if (m_is_closed || !frame.video.has_value())
        return;
    auto helper = HelperConnection::existing();
    if (!helper.has_value())
        return;
    dbgln_if(WEBRTC_DEBUG, "PeerConnectionMedia: shipping encoded frame to rust sender_id={} len={}", sender_id, frame.payload.size());

    auto video = m_outgoing_video.get(sender_id);
    if (!video.has_value() || frame.video->sender_pipeline != video->pipeline)
        return;
    static constexpr u32 FIRST_FRAME_DURATION_MICROS = 33'333;
    auto duration_micros = duration_since_last_sent_frame_micros(video->last_sent_rtp_timestamp, frame.rtp_timestamp, VIDEO_CLOCK_RATE, FIRST_FRAME_DURATION_MICROS);
    helper->send_encoded_video_frame(sender_id, duration_micros, frame.payload.bytes());
}

// The session has settled on what a sender's video is sent in, or on something else than before.
void PeerConnectionMedia::on_video_sender_codec(u64 sender_id, StringView codec, u8 payload_type)
{
    if (m_is_closed)
        return;
    auto codec_id = video_codec_from_name(codec);
    if (codec_id.has_value() && MediaCapture::VideoTrackEncoder::supported_codecs().contains_slow(*codec_id)) {
        m_sender_video_codecs.set(sender_id, { .codec = *codec_id, .payload_type = payload_type });
    } else {
        if (m_outgoing_video.contains(sender_id))
            dbgln("PeerConnectionMedia: The session has no codec to send video in that there is an encoder for");
        m_sender_video_codecs.remove(sender_id);
    }

    auto was_sending = m_outgoing_video.contains(sender_id);
    stop_outgoing_video_for_sender(sender_id);
    auto sender = find_sender(sender_id);
    if (sender && (was_sending || m_ready_senders.contains(sender_id)))
        start_outgoing_video_for_sender(*sender);
}

// The end receiving a sender's video has lost too much of it to go on decoding.
void PeerConnectionMedia::on_key_frame_requested(u64 sender_id)
{
    if (m_is_closed)
        return;
    if (auto video = m_outgoing_video.get(sender_id); video.has_value())
        request_key_frame_for_outgoing_video(video.value());
}

void PeerConnectionMedia::request_key_frames_for_all_outgoing_video()
{
    for (auto& [_, video] : m_outgoing_video)
        request_key_frame_for_outgoing_video(video);
}

void PeerConnectionMedia::request_key_frame_for_outgoing_video(OutgoingVideo& video)
{
    if (video.black_frame_encoder)
        video.black_frame_encoder->request_key_frame();
    else if (video.track)
        video.track->media().request_video_key_frame();
}

PeerConnectionMedia::OutgoingAudioPipeline::OutgoingAudioPipeline(NonnullRefPtr<OutgoingAudioSender> sender)
    : sender(move(sender))
{
}

PeerConnectionMedia::OutgoingAudioPipeline::~OutgoingAudioPipeline()
{
    // The encoder's thread and the worker of a script transform may both still hold on to the sender.
    sender->set_route(OutgoingAudioSender::Nowhere {});
}

void PeerConnectionMedia::start_outgoing_audio_for_sender(GC::Ref<RTCRtpSender> sender)
{
    auto sender_id = sender->sender_id();
    auto track = sender->track();
    if (!track) {
        dbgln_if(WEBRTC_DEBUG, "PeerConnectionMedia: sender_id={} has no track yet, deferring", sender_id);
        return;
    }
    auto helper = HelperConnection::existing();
    if (!helper.has_value())
        return;
    auto audio_sender = OutgoingAudioSender::create(sender_id, helper.release_value(), track->media().audio_fanout());
    audio_sender->set_ssrc(sender->ssrc());
    auto new_pipeline = make<OutgoingAudioPipeline>(move(audio_sender));
    auto* pipeline = new_pipeline.ptr();
    m_outgoing_audio_pipelines.set(sender_id, move(new_pipeline));
    update_route_of_outgoing_audio(*sender);
    pipeline->subscription = make<MediaCapture::AudioTrackSource::Subscription>(*track->media().audio_source(), [weak_self = GC::Weak { *this }, sender_id, pipeline](MediaClient::RemoteLiveAudioSource const& source) {
        auto on_packet = [audio_sender = pipeline->sender](u64 first_sample_index, ByteBuffer packet) {
            audio_sender->send_packet(first_sample_index, move(packet));
        };
        auto on_refused = [weak_self, sender_id] {
            if (auto self = weak_self.ptr())
                self->m_outgoing_audio_pipelines.remove(sender_id);
        };
        pipeline->encoder = MediaClient::RemoteAudioEncoder::create(source, Media::CodecID::Opus, move(on_packet), move(on_refused));
    });
}

void PeerConnectionMedia::update_route_of_outgoing_audio(RTCRtpSender& sender)
{
    if (auto pipeline = m_outgoing_audio_pipelines.get(sender.sender_id()); pipeline.has_value())
        pipeline.value()->sender->set_route_for_transform(sender.has_transform(), sender.script_transform());
}

void PeerConnectionMedia::start_receiving(u64 receiver_id, GC::Ref<RTCRtpReceiver> receiver)
{
    m_receivers_by_id.set(receiver_id, receiver);
    if (auto incoming_audio = receiver->incoming_audio())
        route_incoming_audio(m_pc_id, receiver_id, incoming_audio.release_nonnull());

    if (receiver->track()->is_video()) {
        // Whatever starts playing the track, or a clone of it, partway through needs a frame to start decoding from.
        auto request_key_frame = [pc_id = m_pc_id, receiver_id] {
            if (auto helper = HelperConnection::existing(); helper.has_value())
                helper->request_key_frame(pc_id, receiver_id);
        };
        if (auto source = receiver->encoded_video_source()) {
            source->set_key_frame_request_handler(move(request_key_frame));
        } else {
            auto new_source = MediaCapture::EncodedVideoSource::create(move(request_key_frame));
            receiver->set_encoded_video_source(new_source);
            receiver->track()->media().set_encoded_video_source(new_source);
        }
    }
}

GC::Ptr<RTCRtpReceiver> PeerConnectionMedia::stop_receiving(u64 receiver_id)
{
    m_received_video.remove(receiver_id);
    m_receivers_with_undeliverable_video.remove(receiver_id);
    m_script_transforms_writing_to_receiver.remove(receiver_id);
    m_decoded_video_frames.remove_all_matching([&](u32, DecodedVideoFrames const& decoded) { return decoded.receiver_id == receiver_id; });
    stop_routing_incoming_audio(m_pc_id, receiver_id);

    auto receiver = m_receivers_by_id.take(receiver_id);
    if (!receiver.has_value())
        return nullptr;
    // The receiver may already be receiving the source that took this one's place.
    for (auto const& [_, other_receiver] : m_receivers_by_id) {
        if (other_receiver == *receiver)
            return nullptr;
    }
    return *receiver;
}

void PeerConnectionMedia::stop_routing_all_incoming_audio()
{
    for (auto const& [receiver_id, _] : m_receivers_by_id)
        stop_routing_incoming_audio(m_pc_id, receiver_id);
}

void PeerConnectionMedia::on_encoded_video_frame_received(u64 receiver_id, u32 ssrc, ReadonlySpan<u32> csrcs, u32 rtp_timestamp, u8 payload_type, StringView codec, bool is_key_frame, ReadonlyBytes payload)
{
    if (m_is_closed)
        return;
    auto receiver = m_receivers_by_id.get(receiver_id);
    if (!receiver.has_value())
        return;

    auto codec_id = video_codec_from_name(codec);
    auto script_transform = (*receiver)->script_transform();
    // FIXME: Pass video through SFrame transforms too.
    if (!codec_id.has_value() || (!script_transform && (*receiver)->has_transform())) {
        if (m_receivers_with_undeliverable_video.set(receiver_id) == HashSetResult::InsertedNewEntry)
            dbgln("PeerConnectionMedia: Unable to deliver {} video of receiver {}{}", codec, receiver_id, codec_id.has_value() ? ", which has an SFrame transform"sv : ""sv);
        return;
    }

    FrameSourceLog::of(**receiver).received_frame(ssrc, rtp_timestamp, csrcs);
    EncodedFrame frame {
        .payload = MUST(ByteBuffer::copy(payload)),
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

    deliver_received_video_written_by(*script_transform, receiver_id);
    script_transform->enqueue_encoded_frame(move(frame));
}

void PeerConnectionMedia::deliver_received_video_written_by(RTCRtpScriptTransform& script_transform, u64 receiver_id)
{
    if (auto writing = m_script_transforms_writing_to_receiver.get(receiver_id); script_transform.has_frame_written_callback() && writing.has_value() && writing->ptr().ptr() == &script_transform)
        return;
    m_script_transforms_writing_to_receiver.set(receiver_id, script_transform);
    script_transform.set_on_frame_written([self = GC::Weak { *this }, receiver_id](EncodedFrame frame) {
        if (self && frame.video.has_value() && frame.video->receiver_id == receiver_id)
            self->deliver_received_video_frame(receiver_id, move(frame));
    });
}

void PeerConnectionMedia::decoded_video_frames(u32 ssrc, u64& frames, u64& key_frames) const
{
    auto decoded = m_decoded_video_frames.get(ssrc).value_or({});
    frames = decoded.frames;
    key_frames = decoded.key_frames;
}

void PeerConnectionMedia::deliver_received_video_frame(u64 receiver_id, EncodedFrame frame)
{
    static constexpr u32 VIDEO_RTP_CLOCK_RATE = 90'000;

    if (m_is_closed)
        return;
    auto receiver = m_receivers_by_id.get(receiver_id);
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
            if (auto helper = HelperConnection::existing(); helper.has_value())
                helper->request_key_frame(m_pc_id, receiver_id);
        }
        return;
    }
    received.last_delivered_frame_id = video.frame_id;
    received.last_key_frame_request_time = {};

    auto captured_at = received.timing.capture_time_of(frame.rtp_timestamp, VIDEO_RTP_CLOCK_RATE, MonotonicTime::now());

    HTML::TemporaryExecutionContext context(HTML::relevant_settings_object_of_global_scope(*m_relevant_global_object));
    // NB: The receiver's track and its clones share the source, so they all get the frame.
    RefPtr source = (*receiver)->encoded_video_source();
    if (!source)
        return;
    FrameSourceLog::of(**receiver).delivered_frame(frame.ssrc, frame.rtp_timestamp);
    // Only a frame that a track gets can be shown.
    if (source->has_tracks()) {
        auto& decoded = m_decoded_video_frames.ensure(frame.ssrc);
        decoded.receiver_id = receiver_id;
        ++decoded.frames;
        if (video.is_key_frame)
            ++decoded.key_frames;
    }
    source->deliver({
        .codec_id = video.codec,
        .is_key_frame = video.is_key_frame,
        .captured_at = captured_at,
        .data = frame.payload.bytes(),
    });
}

PeerConnectionMedia* web_rtc_peer_connection_media_create(HTML::EnvironmentSettingsObject& settings_object, u64 pc_id)
{
    // NB: Only a Window has peer connections.
    return PeerConnectionMedia::create(as<HTML::Window>(settings_object.global_object_impl()), pc_id).ptr();
}

void web_rtc_peer_connection_media_close(PeerConnectionMedia& media)
{
    media.close();
}

void web_rtc_peer_connection_media_on_sender_track_changed(PeerConnectionMedia& media, RTCRtpSender& sender)
{
    media.on_sender_track_changed(sender);
}

void web_rtc_peer_connection_media_on_sender_transform_changed(PeerConnectionMedia& media, RTCRtpSender& sender)
{
    media.on_sender_transform_changed(sender);
}

void web_rtc_peer_connection_media_stop_sender(PeerConnectionMedia& media, RTCRtpSender& sender)
{
    media.stop_sender(sender);
}

void web_rtc_peer_connection_media_request_key_frames_for_all_outgoing_video(PeerConnectionMedia& media)
{
    media.request_key_frames_for_all_outgoing_video();
}

void web_rtc_peer_connection_media_start_receiving(PeerConnectionMedia& media, u64 receiver_id, RTCRtpReceiver& receiver)
{
    media.start_receiving(receiver_id, receiver);
}

RTCRtpReceiver* web_rtc_peer_connection_media_stop_receiving(PeerConnectionMedia& media, u64 receiver_id)
{
    return media.stop_receiving(receiver_id).ptr();
}

void web_rtc_peer_connection_media_on_sender_track_ready(PeerConnectionMedia& media, u64 sender_id, u32 ssrc)
{
    media.on_sender_track_ready(sender_id, ssrc);
}

void web_rtc_peer_connection_media_on_video_sender_codec(PeerConnectionMedia& media, u64 sender_id, ReadonlyBytes codec, u8 payload_type)
{
    media.on_video_sender_codec(sender_id, StringView { codec }, payload_type);
}

void web_rtc_peer_connection_media_on_key_frame_requested(PeerConnectionMedia& media, u64 sender_id)
{
    media.on_key_frame_requested(sender_id);
}

void web_rtc_peer_connection_media_on_encoded_video_frame_received(PeerConnectionMedia& media, u64 receiver_id, u32 ssrc, ReadonlySpan<u32> csrcs, u32 rtp_timestamp, u8 payload_type, ReadonlyBytes codec, bool is_key_frame, ReadonlyBytes payload)
{
    media.on_encoded_video_frame_received(receiver_id, ssrc, csrcs, rtp_timestamp, payload_type, StringView { codec }, is_key_frame, payload);
}

void web_rtc_peer_connection_media_decoded_video_frames(PeerConnectionMedia const& media, u32 ssrc, u64* frames, u64* key_frames)
{
    media.decoded_video_frames(ssrc, *frames, *key_frames);
}

}
