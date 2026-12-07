/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/MediaStreamTrack.h>
#include <LibWeb/Bindings/RTCRtpReceiver.h>
#include <LibWeb/Bindings/RTCRtpSender.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Forward.h>

namespace Web::MediaCapture {

class EncodedVideoSource;

}

namespace Web::WebRTC {

using RTCRtpReceiverTransform = Variant<GC::Ref<RTCSFrameReceiverTransform>, GC::Ref<RTCRtpScriptTransform>, Empty>;

class RTCRtpReceiver final : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(RTCRtpReceiver, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(RTCRtpReceiver);

public:
    static GC::Ref<RTCRtpReceiver> create(Bindings::MediaStreamTrackKind);
    virtual ~RTCRtpReceiver() override;

    static Optional<Bindings::RTCRtpCapabilities> get_capabilities(Utf16View kind);

    GC::Ref<MediaCapture::MediaStreamTrack> track() const;

    Vector<Bindings::RTCRtpContributingSource> get_contributing_sources();
    Vector<Bindings::RTCRtpSynchronizationSource> get_synchronization_sources();
    void received_frame(u32 ssrc, u32 rtp_timestamp, Vector<u32> csrcs, Optional<u8> audio_level = {}, Vector<u8> csrc_levels = {});
    void delivered_frame(u32 ssrc, u32 rtp_timestamp, double timestamp);

    RTCRtpReceiverTransform transform() const;
    WebIDL::ExceptionOr<void> set_transform(RTCRtpReceiverTransform);

    // [[AssociatedRemoteMediaStreams]]
    Vector<GC::Ref<MediaCapture::MediaStream>> const& associated_remote_streams() const { return m_associated_remote_streams; }
    void set_associated_remote_streams(Vector<GC::Ref<MediaCapture::MediaStream>>&&);

    // What the receiver receives video from, which its track and that track's clones share. It goes on giving the
    // clones frames once the receiver's own track is stopped.
    MediaCapture::EncodedVideoSource* encoded_video_source() const { return m_encoded_video_source.ptr(); }
    void set_encoded_video_source(NonnullRefPtr<MediaCapture::EncodedVideoSource>);

private:
    explicit RTCRtpReceiver(GC::Ref<MediaCapture::MediaStreamTrack>);
    virtual void visit_edges(JS::Cell::Visitor&) override;

    struct FrameSources {
        u32 ssrc;
        u32 rtp_timestamp;
        Vector<u32> csrcs;
        Optional<u8> audio_level;
        Vector<u8> csrc_levels;
    };
    Vector<FrameSources> m_pending_frames;
    Vector<Bindings::RTCRtpContributingSource> m_contributing_sources;
    Vector<Bindings::RTCRtpSynchronizationSource> m_synchronization_sources;
    Optional<u64> m_last_query_task;
    void expire_sources();

    // [[ReceiverTrack]]
    GC::Ref<MediaCapture::MediaStreamTrack> m_track;
    RTCRtpReceiverTransform m_transform { Empty {} };
    Vector<GC::Ref<MediaCapture::MediaStream>> m_associated_remote_streams;
    RefPtr<MediaCapture::EncodedVideoSource> m_encoded_video_source;
};

}
