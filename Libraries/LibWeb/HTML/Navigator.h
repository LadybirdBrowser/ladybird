/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Gamepad/NavigatorGamepad.h>
#include <LibWeb/MediaCapture/MediaDevices.h>

namespace Web::HTML {

class Navigator
    : public Bindings::GCAllocatedWrappable
    , public Gamepad::NavigatorGamepadPartial {
    WEB_WRAPPABLE(Navigator, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(Navigator);

public:
    [[nodiscard]] static GC::Ref<Navigator> create(Window&);

    // FIXME: Implement NavigatorContentUtilsMixin

    bool pdf_viewer_enabled() const;

    bool webdriver() const;

    Window& window() const { return *m_window; }

    GC::Ref<MediaSession::MediaSession> media_session();
    GC::Ref<MediaCapture::MediaDevices> media_devices();
    void webkit_get_user_media(MediaCapture::MediaStreamConstraints const&, GC::Ref<WebIDL::CallbackType> success_callback, GC::Ref<WebIDL::CallbackType> error_callback);
    GC::Ptr<MediaCapture::MediaDevices> media_devices_if_created() const { return m_media_devices; }

    virtual ~Navigator() override;

protected:
    virtual void visit_edges(GC::Cell::Visitor&) override;

private:
    explicit Navigator(Window&);

    GC::Ref<Window> m_window;

    // https://w3c.github.io/mediasession/#dom-navigator-mediasession
    GC::Ptr<MediaSession::MediaSession> m_media_session;

    // https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    GC::Ptr<MediaCapture::MediaDevices> m_media_devices;
};

}
