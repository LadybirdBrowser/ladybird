/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <CameraServer/CaptureSession.h>
#include <CameraServer/RustFFI.h>
#include <LibCamera/StreamRequest.h>

namespace CameraServer {

static_assert(to_underlying(PixelFormat::I420) == to_underlying(RustFFI::PixelFormat::I420));
static_assert(to_underlying(PixelFormat::NV12) == to_underlying(RustFFI::PixelFormat::NV12));
static_assert(to_underlying(PixelFormat::YUY2) == to_underlying(RustFFI::PixelFormat::YUY2));
static_assert(to_underlying(PixelFormat::BGRA) == to_underlying(RustFFI::PixelFormat::BGRA));
static_assert(to_underlying(Camera::CaptureFailure::Refused) == to_underlying(RustFFI::CaptureFailure::Refused));
static_assert(to_underlying(Camera::CaptureFailure::DeviceUnavailable) == to_underlying(RustFFI::CaptureFailure::DeviceUnavailable));
static_assert(RustFFI::MAXIMUM_PICTURE_DIMENSION == Camera::MAXIMUM_PICTURE_DIMENSION);

namespace {

class FrameInputListener final : public CameraStreamListener {
public:
    explicit FrameInputListener(RustFFI::FrameInput const* input)
        : m_input(input)
    {
    }

    virtual ~FrameInputListener() override
    {
        RustFFI::camera_server_frame_input_release(m_input);
    }

    virtual void format_decided(u32 width, u32 height, u32 frame_rate) override
    {
        RustFFI::camera_server_frame_input_format_decided(m_input, width, height, frame_rate);
    }

    virtual void frame_arrived(RawFrame const& frame) override
    {
        RustFFI::camera_server_frame_input_frame_arrived(m_input,
            {
                .format = static_cast<RustFFI::PixelFormat>(to_underlying(frame.format)),
                .width = frame.width,
                .height = frame.height,
                .data = frame.data,
                .bytes_per_row = frame.bytes_per_row,
                .captured_at_nanoseconds = frame.captured_at.nanoseconds(),
            });
    }

    virtual void ended(Camera::CaptureFailure failure) override
    {
        RustFFI::camera_server_frame_input_ended(m_input, static_cast<RustFFI::CaptureFailure>(to_underlying(failure)));
    }

private:
    RustFFI::FrameInput const* m_input;
};

}

static void session_is_ready(void* callbacks, u32 width, u32 height, u32 frame_rate)
{
    static_cast<CaptureSession::Callbacks*>(callbacks)->on_ready(width, height, frame_rate);
}

static void session_ended(void* callbacks, RustFFI::CaptureFailure failure)
{
    static_cast<CaptureSession::Callbacks*>(callbacks)->on_ended(static_cast<Camera::CaptureFailure>(to_underlying(failure)));
}

static void destroy_callbacks(void* callbacks)
{
    delete static_cast<CaptureSession::Callbacks*>(callbacks);
}

NonnullOwnPtr<CaptureSession> CaptureSession::create(Callbacks callbacks, Camera::StreamRequest request)
{
    auto* session = RustFFI::camera_server_capture_session_create(request.width, request.height, request.frame_rate,
        {
            .context = new Callbacks(move(callbacks)),
            .ready = session_is_ready,
            .ended = session_ended,
            .destroy = destroy_callbacks,
        });
    return adopt_own(*new CaptureSession(session));
}

CaptureSession::CaptureSession(RustFFI::CaptureSession const* session)
    : m_session(session)
{
}

CaptureSession::~CaptureSession()
{
    RustFFI::camera_server_capture_session_destroy(m_session);
}

NonnullRefPtr<CameraStreamListener> CaptureSession::listener() const
{
    return adopt_ref(*new FrameInputListener(RustFFI::camera_server_capture_session_input(m_session)));
}

void CaptureSession::attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint> reader)
{
    auto handed_over = reader.handle().hand_over_to_rust([this](LadybirdIPCTransportHandle handle) {
        RustFFI::camera_server_capture_session_attach_reader(m_session, handle);
    });
    if (handed_over.is_error()) {
        warnln("CameraServer: Unable to connect a picture reader: {}", handed_over.error());
        RustFFI::camera_server_capture_session_detach_reader(m_session);
    }
}

void CaptureSession::close()
{
    RustFFI::camera_server_capture_session_close(m_session);
}

void prepare_frame_conversion()
{
    RustFFI::camera_server_prepare_frame_conversion();
}

}
