/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullOwnPtr.h>
#include <LibWebView/MediaSessionCoordinator.h>

namespace WebView {

namespace Detail {

struct SystemMediaControls;

}

class WEBVIEW_API MediaSessionPlatformBackendWindows final : public MediaSessionPlatformBackend {
public:
    static ErrorOr<NonnullOwnPtr<MediaSessionPlatformBackendWindows>> create();
    virtual ~MediaSessionPlatformBackendWindows() override;

    virtual void update(Optional<NowPlayingState> const&) override;

private:
    explicit MediaSessionPlatformBackendWindows(NonnullOwnPtr<Detail::SystemMediaControls>);

    void perform(Web::Bindings::MediaSessionAction, Optional<double> seek_time);
    void clear();
    void update_display_text();
    void update_timeline();
    void update_seek_handler(bool can_seek);
    void update_artwork(RefPtr<Gfx::Bitmap const> const&);
    void show_artwork(u64 generation);

    NonnullOwnPtr<Detail::SystemMediaControls> m_controls;
};

}
