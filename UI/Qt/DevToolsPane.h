/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibWebView/Forward.h>
#include <UI/Qt/DockedPanel.h>

namespace WebView {

enum class DevToolsDetachReason : u8;

}

namespace Ladybird {

class DevToolsPage;
class PageCover;
class Tab;
class WebContentView;
class WebUIPage;

// Shows the developer tools of a tab beside its page. The tools are a page of their own, in a view that the tab's view
// owns. The pane outlives that page, and offers to load it again if it crashes.
class DevToolsPane final : public DockedPanel {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DevToolsPane(Tab&);
    virtual ~DevToolsPane() override;

    static DevToolsPane* for_view(u64 view_id);
    static DevToolsPane* for_page(u64 web_ui_id);
    static NonnullOwnPtr<WebUIPage> create_page(u64 web_ui_id, u64 view_id);

    // The side and size are the same for the tools of every tab.
    static void set_side_of_all(DockSide);

    Tab& tab() const { return m_tab; }
    // None while the tools are stopped.
    WebContentView* view() const { return m_view; }

    // Whether the page of the tools has opened and shows.
    bool is_ready() const { return m_page && !m_cover_until_first_frame; }

    enum class Panel : u8 {
        Elements,
        Console,
    };
    // These wait for the tools to open, if they have yet to.
    void show_panel(Panel);
    bool shows_panel(Panel) const;
    void toggle_element_picker();
    void send_debugger_command(StringView);

    bool has_focus() const;
    void take_focus(Qt::FocusReason = Qt::OtherFocusReason);
    QWidget& focus_target();
    // The window shows or hides the pane with its tab, which then gives back the focus that the pane had.
    void will_hide();
    bool had_focus_when_hidden() const { return m_had_focus_when_hidden; }

    void close();
    bool is_closing() const { return m_is_closing; }

    void did_change_window();
    void update_chrome_style();

    void page_did_open(DevToolsPage const&);
    void page_did_close(DevToolsPage const&);
    void did_show_panel(String const&);
    void save_page_settings(String const&);
    void did_detach(WebView::DevToolsDetachReason);

private:
    virtual void user_did_resize_to(int size) override;

    void follow_settings();
    void load_tools();
    void remove_tools();
    void stop();
    void let_go_of_focus();
    void send_waiting_requests();

    Tab& m_tab;
    WebContentView* m_view { nullptr };
    // Keeps the color of a page that is not there yet from flashing up.
    PageCover* m_cover_until_first_frame { nullptr };
    QWidget* m_stopped_screen { nullptr };

    DevToolsPage const* m_page { nullptr };
    Optional<String> m_shown_panel;
    Optional<String> m_panel_to_show;
    bool m_wants_element_picker { false };
    bool m_had_focus_when_hidden { false };
    bool m_is_closing { false };
};

}
