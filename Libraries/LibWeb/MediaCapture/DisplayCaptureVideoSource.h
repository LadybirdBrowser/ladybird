/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>

class ScreenCaptureServerEndpoint;

namespace Web::MediaCapture {

struct DisplayCaptureSource;

// The part of Bindings/Rust/src/media_capture/display_capture_source.rs that knows the tracks of a captured display.
class DisplayCaptureVideoSource final : public VideoPictureSource {
public:
    explicit DisplayCaptureVideoSource(DisplayCaptureSource const*);
    virtual ~DisplayCaptureVideoSource() override;

    using VideoPictureSource::tracks;
    virtual Optional<Gfx::IntSize> picture_size() const override;

private:
    virtual void did_create_remote_source(MediaClient::RemoteLivePictureSource&) override;
    virtual void did_lose_last_track() override;

    DisplayCaptureSource const* m_source;
};

// Installed by the process that reaches Hub, which passes one client on to each ScreenCaptureServer of the process, and
// drops the client if there is no server.
WEB_API void set_screen_capture_server_connector(Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)>);

}
