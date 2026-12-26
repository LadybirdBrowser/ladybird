/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibCore/Forward.h>
#include <LibGfx/Size.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/Forward.h>

namespace WebView {

// The popup that the toolbar button of a WebExtension opens: a page of the extension, in the extension's process, that
// is part of the tab whose button the user clicked, and that is sized to fit its content. Sizes are in CSS pixels.
//
// The popup is shown once its page has loaded and shows content, at the size that the content asks for, so that the user
// does not see the page being put together. That may take a while, as many pages wait for the background page of their
// extension, which may have a lot to do as the browser starts.
//
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/user_interface/Popups
class WEBVIEW_API ExtensionPopup : public Weakable<ExtensionPopup> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr Gfx::IntSize minimum_size { 25, 25 };
    static constexpr Gfx::IntSize maximum_size { 800, 600 };
    static Gfx::IntSize clamped_size(Gfx::IntSize);

    // How long a popup that is shown waits after its content asks for another size before it takes the size asked for
    // last. A popup that is not shown yet waits this long at most for its page to report its size at a new size.
    static constexpr AK::Duration resize_delay = AK::Duration::from_milliseconds(50);

    // How long a popup that could be shown waits for what it still lacks, before it is shown as it is: to load, to show
    // content rather than only a background or a frame, or to settle on a size.
    static constexpr AK::Duration longest_wait_to_be_complete = AK::Duration::from_milliseconds(500);
    // How long a popup waits at most from when it starts to load, whatever it lacks.
    static constexpr AK::Duration longest_wait_to_show = AK::Duration::from_seconds(5);

    virtual ~ExtensionPopup();

    virtual ViewImplementation& view() = 0;
    u64 owner_view_id() const { return m_owner_view_id; }
    String const& extension_id() const { return m_extension_id; }
    ExtensionButton button() const { return m_button; }
    Gfx::IntSize size() const { return m_size; }

    void load(URL::URL const&);
    bool may_show(URL::URL const&) const;

    // The popup as JSON, for tests: its URL, its size, whether it is shown, whether it takes input, and whether the view
    // is its owner.
    String state_for_testing(ViewImplementation const& view);
    // For tests: called with the empty string once the popup's page has loaded, or with why it did not if the popup
    // closes first.
    void set_on_load_for_testing(Function<void(String)> on_load) { m_on_load_for_testing = move(on_load); }

protected:
    ExtensionPopup(u64 owner_view_id, String extension_id, ExtensionButton);

    // Takes over the callbacks of the view that shows the popup's page, once there is one.
    void attach_to_view();
    virtual void did_resize(Gfx::IntSize) = 0;
    virtual void did_become_ready_to_show() = 0;

private:
    void did_change_preferred_size(Gfx::IntSize, Web::DevicePixelSize viewport_size);
    bool has_painted();
    bool shows_content();
    bool has_something_to_show();
    bool has_presented_content();
    void did_load_or_paint();
    void take_pending_size();
    void size_may_have_settled();
    void show_if_ready();
    void show();

    u64 m_owner_view_id { 0 };
    String m_extension_id;
    ExtensionButton m_button;
    Gfx::IntSize m_size { minimum_size };
    Gfx::IntSize m_pending_size { minimum_size };
    Vector<Gfx::IntSize> m_sizes_taken_before_show;
    Optional<Web::DevicePixelSize> m_viewport_before_resize;
    Optional<URL::Origin> m_origin;
    NonnullRefPtr<Core::Timer> m_resize_timer;
    NonnullRefPtr<Core::Timer> m_show_incomplete_timer;
    NonnullRefPtr<Core::Timer> m_show_timer;
    bool m_has_loaded { false };
    // The document that painted last, which may be one that the popup has left since, and its first frame with content.
    Optional<Web::HTML::CrossProcessId> m_painted_document_id;
    Optional<u64> m_content_frame_generation;
    // The document that the popup was showing as it started to go to another page, whose paints no longer count.
    Optional<Web::HTML::CrossProcessId> m_departing_document_id;
    bool m_is_shown { false };
    Function<void(String)> m_on_load_for_testing;
};

}
