/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/I420Conversion.h>
#include <LibWeb/MediaCapture/CameraVideoSource.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaCapture {

// The CameraServer converts RGB into limited range by the BT.601 matrix, and YUV from a camera is taken to be the same.
static constexpr Media::CodingIndependentCodePoints CAMERA_PICTURE_CODE_POINTS {
    Media::ColorPrimaries::Unspecified,
    Media::TransferCharacteristics::Unspecified,
    Media::MatrixCoefficients::BT601,
    Media::VideoFullRangeFlag::Studio,
};

NonnullRefPtr<CameraVideoSource> CameraVideoSource::create()
{
    return adopt_ref(*new CameraVideoSource);
}

CameraVideoSource::CameraVideoSource() = default;
CameraVideoSource::~CameraVideoSource() = default;

void CameraVideoSource::open(Page& page, ByteString const& device_id, Camera::StreamRequest request, Function<void(ErrorOr<void>)> on_opened)
{
    // NB: The stream is this source's alone, so its pictures stop coming before the source is gone.
    auto promise = page.client().create_camera_capture_stream(device_id, request, [this](Camera::Frame const& frame) {
        deliver_frame(frame);
    });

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

void CameraVideoSource::deliver_frame(Camera::Frame const& frame)
{
    if (!has_tracks())
        return;
    if (!m_frame_pool) {
        auto pool = Media::VideoFramePool::create();
        if (pool.is_error())
            return;
        m_frame_pool = pool.release_value();
    }
    auto size = Gfx::IntSize { static_cast<int>(frame.width), static_cast<int>(frame.height) };
    auto to_fill = Media::acquire_video_frame_to_fill(*m_frame_pool, Media::i420_frame_metadata(size, CAMERA_PICTURE_CODE_POINTS));
    if (to_fill.is_error()) {
        dbgln("CameraVideoSource: Dropping a camera frame: {}", to_fill.error());
        return;
    }

    // The planes follow each other in the camera's buffer, and their rows have no padding in either buffer.
    auto& planes = to_fill.value().planes;
    auto y_size = planes.y_data().size();
    auto chroma_size = planes.u_data().size();
    if (frame.i420.size() < y_size + 2 * chroma_size)
        return;
    frame.i420.slice(0, y_size).copy_to(planes.y_data());
    frame.i420.slice(y_size, chroma_size).copy_to(planes.u_data());
    frame.i420.slice(y_size + chroma_size, chroma_size).copy_to(planes.v_data());
    deliver(move(to_fill.value().frame), frame.captured_at);
}

void CameraVideoSource::camera_is_gone()
{
    // Letting go of the stream can be the last thing that kept this source.
    NonnullRefPtr protector = *this;
    m_stream = nullptr;
    m_frame_pool = nullptr;
    end_tracks_for_lost_source();
}

void CameraVideoSource::did_lose_last_track()
{
    // Nothing looks through the camera any more, so the server closes it, and the Browser's indicator goes out.
    m_stream = nullptr;
    m_frame_pool = nullptr;
}

}
