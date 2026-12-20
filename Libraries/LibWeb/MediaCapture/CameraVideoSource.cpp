/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/TransportHandle.h>
#include <LibWeb/MediaCapture/CameraVideoSource.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaCapture {

NonnullRefPtr<CameraVideoSource> CameraVideoSource::create()
{
    return adopt_ref(*new CameraVideoSource);
}

CameraVideoSource::CameraVideoSource() = default;
CameraVideoSource::~CameraVideoSource() = default;

void CameraVideoSource::open(Page& page, ByteString const& device_id, Camera::StreamRequest request, Function<void(ErrorOr<void>)> on_opened)
{
    auto promise = page.client().create_camera_capture_stream(device_id, request);

    struct Opening : public RefCounted<Opening> {
        Function<void(ErrorOr<void>)> on_opened;
    };
    auto opening = adopt_ref(*new Opening);
    opening->on_opened = move(on_opened);

    promise->when_resolved([self = NonnullRefPtr(*this), opening](NonnullRefPtr<Camera::CaptureStream>& stream) {
        self->m_stream = stream;
        // FIXME: Open the camera again when only its server is gone, as the microphone's tracks do.
        stream->on_capture_lost = [self = self.ptr()] { self->camera_is_gone(); };
        stream->on_capture_ended = [self = self.ptr()] { self->camera_is_gone(); };
        opening->on_opened({});
    });
    promise->when_rejected([self = NonnullRefPtr(*this), opening](Error& error) {
        opening->on_opened(Error::copy(error));
    });
}

Optional<Gfx::IntSize> CameraVideoSource::picture_size() const
{
    if (!m_stream)
        return {};
    return Gfx::IntSize { static_cast<int>(width()), static_cast<int>(height()) };
}

void CameraVideoSource::did_create_remote_source(MediaClient::RemoteLivePictureSource& source)
{
    if (!m_stream)
        return;

    auto connect = [&]() -> ErrorOr<void> {
        auto channel = TRY(IPC::TransportHandle::create_pair());
        TRY(source.feed_from_camera(move(channel.first)));
        m_stream->attach_reader(move(channel.second));
        return {};
    };
    auto result = connect();
    if (result.is_error() && !m_reported_channel_failure) {
        dbgln("CameraVideoSource: Unable to connect the camera to the media server: {}", result.error());
        m_reported_channel_failure = true;
    }
}

void CameraVideoSource::camera_is_gone()
{
    // Letting go of the stream can be the last thing that kept this source.
    NonnullRefPtr protector = *this;
    m_stream = nullptr;
    end_tracks_for_lost_source();
}

void CameraVideoSource::did_lose_last_track()
{
    // Nothing looks through the camera any more, so the server closes it, and the Browser's indicator goes out.
    m_stream = nullptr;
}

}
