/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibCore/Forward.h>
#include <LibGfx/Size.h>
#include <LibURL/Origin.h>
#include <LibWebView/Forward.h>

namespace WebView {

// The popup that the toolbar button of a WebExtension opens: a page of the extension, in the extension's process, that
// is part of the tab whose button the user clicked, and that is sized to fit its content. Sizes are in CSS pixels.
//
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/user_interface/Popups
class WEBVIEW_API ExtensionPopup : public Weakable<ExtensionPopup> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr Gfx::IntSize minimum_size { 25, 25 };
    static constexpr Gfx::IntSize maximum_size { 800, 600 };
    static Gfx::IntSize clamped_size(Gfx::IntSize);

    // How long the popup waits after its content asks for another size before it takes the size asked for last, so that
    // a page that changes its size as it loads resizes the popup once.
    static constexpr AK::Duration resize_delay = AK::Duration::from_milliseconds(50);

    virtual ~ExtensionPopup();

    virtual ViewImplementation& view() = 0;
    u64 owner_view_id() const { return m_owner_view_id; }
    String const& extension_id() const { return m_extension_id; }
    Gfx::IntSize size() const { return m_size; }

    void load(URL::URL const&);
    bool may_show(URL::URL const&) const;

    // The popup as JSON, for tests: its URL, its size, whether it takes input, and whether the view is its owner.
    String state_for_testing(ViewImplementation const& view);
    // For tests: called with the empty string once the popup's page has loaded, or with why it did not if the popup
    // closes first.
    void set_on_load_for_testing(Function<void(String)> on_load) { m_on_load_for_testing = move(on_load); }

protected:
    ExtensionPopup(u64 owner_view_id, String extension_id);

    // Takes over the callbacks of the view that shows the popup's page, once there is one.
    void attach_to_view();
    virtual void did_resize(Gfx::IntSize) = 0;

private:
    void did_change_preferred_size(Gfx::IntSize);

    u64 m_owner_view_id { 0 };
    String m_extension_id;
    Gfx::IntSize m_size { minimum_size };
    Gfx::IntSize m_pending_size { minimum_size };
    Optional<URL::Origin> m_origin;
    RefPtr<Core::Timer> m_resize_timer;
    Function<void(String)> m_on_load_for_testing;
};

}
