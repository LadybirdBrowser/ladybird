/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <Hub/HubClientEndpoint.h>
#include <LibWebView/ViewImplementation.h>

namespace Hub {

// A tab's view. It holds the tab's pages and everything else about them, and leaves showing them to its ViewHost.
class View final : public WebView::ViewImplementation {
public:
    AK_ALLOC_WITH_KMALLOC;

    struct InitialState {
        WebView::IsPrivate is_private { WebView::IsPrivate::No };
        double device_pixel_ratio { 1.0 };
        double maximum_frames_per_second { 60.0 };
        Optional<u64> display_id;
        Optional<float> high_dynamic_range_headroom;
        Core::AnonymousBuffer system_theme;
        Optional<ScreenRects> screen_rects;
        Optional<u64> owner_view_id;
        // The page host that the view belongs to from the start, so that its page never presents frames for anything
        // else first.
        Optional<u64> page_host_id;
        bool websites_prefer_dark { false };
        // The view of a tab can open others and ask the user about things, unlike that of a Picture-in-Picture window.
        bool is_tab { true };
        bool scales_frames_to_fit { false };
        bool is_extension_popup { false };
        Optional<u64> extension_sidebar_window {};
    };

    explicit View(InitialState);

    ErrorOr<void> initialize(Optional<WebView::CanonicalTraversable&>);
    InitialState initial_state_for_related_view() const;

    ViewState current_state() const;

    // Tells the UI where the view has changed, which it must hear of before anything that makes it look.
    void push_state_to_ui();

    void did_get_answer(u64 answer_id, bool answer);
    void did_get_permission_answer(u64 answer_id, Web::Permissions::PromptOutcome);
    void did_get_passkey_choice(u64 answer_id, Optional<u32> index);
    void did_get_pin(u64 answer_id, Optional<String> pin);

    Gfx::IntSize screen_size() const;

    void set_viewport(Web::DevicePixelSize, double device_pixel_ratio);
    void set_system_theme(Core::AnonymousBuffer);
    void set_screen_rects(ScreenRects);
    void set_wants_frame_notifications(bool wants_frame_notifications) { m_wants_frame_notifications = wants_frame_notifications; }
    void did_install_backing_stores_in_ui();

    // Whether the view is that of a tab, rather than of a window that is part of one.
    bool is_tab() const { return m_is_tab; }

    using ViewImplementation::rect_fitting_frame;
    using ViewImplementation::set_page_background_color_to_system_canvas;

private:
    // ^WebView::ViewImplementation
    virtual void prepare_page_for_navigable(WebView::WebContentPage&) override;
    virtual Core::AnonymousBuffer system_theme() override { return m_system_theme; }
    virtual Optional<ScreenRects> screen_rects() const override { return m_screen_rects; }
    virtual void update_zoom() override;
    virtual void did_change_state() override { push_state_to_ui(); }
    virtual bool supports_discarding() const override { return m_is_tab; }
    virtual void did_request_discard() override;
    virtual Web::DevicePixelSize viewport_size() const override { return m_viewport_size; }
    virtual Gfx::IntPoint to_content_position(Gfx::IntPoint widget_position) const override { return widget_position; }
    virtual Gfx::IntPoint to_widget_position(Gfx::IntPoint content_position) const override { return content_position; }
    virtual void did_request_context_menu(WebView::ContextMenuRequest) override;
    virtual void did_make_link_to_highlight(Optional<URL::URL>) override;
    virtual void did_change_session_history(WebView::SessionHistorySnapshot const&, URL::URL const&) override;
    virtual void did_visit_page(URL::URL const&, Optional<String> const& title, WebView::HistoryVisitTransition) override;
    virtual void did_change_visited_page_title(URL::URL const&, String const&) override;
    virtual void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)>) const override;
    virtual void did_accept_presented_backing_store(i32 bitmap_id, Gfx::IntRect damage_rect) override;
    // NB: The UI hands a backing store back, once it no longer shows what is in it.
    virtual void release_backing_store(i32) override { }
    virtual void did_change_how_page_host_shows_view() override;
    virtual void did_present_frame_in_remote_layer(Gfx::IntSize, double device_pixel_ratio) override;

    void forward_callbacks_to_ui(bool is_tab);

    Core::AnonymousBuffer m_system_theme;
    Optional<ScreenRects> m_screen_rects;
    Web::DevicePixelSize m_viewport_size;
    bool m_websites_prefer_dark { false };
    bool m_is_tab { true };
    Optional<Utf16String> m_loading_navigation_id;
    ByteBuffer m_last_state_pushed_to_ui;
    bool m_wants_frame_notifications { false };
    bool m_ui_awaits_first_frame_in_remote_layer { false };

    // What the view waits to hear from the user, through the UI.
    HashMap<u64, Function<void(bool)>> m_pending_answers;
    // The answer that the prompt for the touch of a security key gives when the user cancels it.
    Optional<u64> m_security_key_prompt_answer_id;
    HashMap<u64, WebView::PermissionPromptCallback> m_pending_permission_answers;
    HashMap<u64, WebView::PasskeyChoiceCallback> m_pending_passkey_choices;
    HashMap<u64, Function<void(Optional<String>)>> m_pending_pins;
    u64 m_next_answer_id { 1 };
};

}
