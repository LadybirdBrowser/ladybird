/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibURL/InternalURLs.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>
#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QTimer>
#include <QVBoxLayout>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DevToolsPage.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/DevToolsWindow.h>
#include <UI/Qt/PageCover.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>

namespace Ladybird {

static constexpr int DEFAULT_WIDTH = 520;
static constexpr int MINIMUM_WIDTH = 280;
static constexpr int DEFAULT_HEIGHT = 320;
static constexpr int MINIMUM_HEIGHT = 120;
// Once the tools have opened, they show by then even if no new frame of them came.
static constexpr int LONGEST_WAIT_FOR_FIRST_FRAME_MS = 500;

static Vector<DevToolsPane*>& all_panes()
{
    static NeverDestroyed<Vector<DevToolsPane*>> s_panes;
    return *s_panes;
}

static StringView panel_id(DevToolsPane::Panel panel)
{
    switch (panel) {
    case DevToolsPane::Panel::Elements:
        return "elements"sv;
    case DevToolsPane::Panel::Console:
        return "console"sv;
    }
    VERIFY_NOT_REACHED();
}

DevToolsPane::DevToolsPane(Tab& tab)
    : DockedPanel(&tab.browser_window().tab_widget().page_column(), Application::settings().tab_settings().devtools_side,
          { .minimum = MINIMUM_WIDTH, .by_default = DEFAULT_WIDTH }, { .minimum = MINIMUM_HEIGHT, .by_default = DEFAULT_HEIGHT })
    , m_tab(tab)
{
    hide();
    setObjectName("LadybirdDevToolsPane");
    setAccessibleName("Developer tools");
    auto* layout = new QVBoxLayout(&content());
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);

    all_panes().append(this);
    follow_settings();
    load_tools();
}

DevToolsPane::~DevToolsPane()
{
    all_panes().remove_first_matching([&](auto* pane) { return pane == this; });
    if (m_window)
        m_window->release_pane();
}

DevToolsPane* DevToolsPane::for_view(u64 view_id)
{
    for (auto* pane : all_panes()) {
        if (pane->m_view && pane->m_view->view_id() == view_id)
            return pane;
    }
    return nullptr;
}

DevToolsPane* DevToolsPane::for_page(u64 web_ui_id)
{
    for (auto* pane : all_panes()) {
        if (pane->m_page && pane->m_page->id() == web_ui_id)
            return pane;
    }
    return nullptr;
}

NonnullOwnPtr<WebUIPage> DevToolsPane::create_page(u64 web_ui_id, u64 view_id)
{
    return make<DevToolsPage>(web_ui_id, for_view(view_id));
}

void DevToolsPane::set_side_of_all(DockSide side)
{
    auto tab_settings = Application::settings().tab_settings();
    tab_settings.devtools_side = side;
    tab_settings.devtools_in_window = false;
    Application::settings().set_tab_settings(tab_settings);
    for (auto* pane : all_panes())
        pane->follow_settings();
}

void DevToolsPane::move_all_to_windows()
{
    auto tab_settings = Application::settings().tab_settings();
    tab_settings.devtools_in_window = true;
    Application::settings().set_tab_settings(tab_settings);
    for (auto* pane : all_panes())
        pane->follow_settings();
}

void DevToolsPane::follow_settings()
{
    if (m_is_closing)
        return;
    auto const& tab_settings = Application::settings().tab_settings();
    if (tab_settings.devtools_in_window) {
        if (is_docked())
            move_to_window();
    } else {
        if (!is_docked())
            move_beside_page();
        set_side(tab_settings.devtools_side);
        auto size = takes_width() ? tab_settings.devtools_width : tab_settings.devtools_height;
        if (size.has_value())
            set_panel_size(*size);
    }
    update_chrome_style();
    if (m_page)
        m_page->send_dock_state();
    m_tab.browser_window().tab_widget().devtools_pane_changed(m_tab);
}

void DevToolsPane::move_to_window()
{
    m_window = new DevToolsWindow(*this, m_tab);
    // The page takes the room that the tools leave.
    m_tab.browser_window().tab_widget().devtools_pane_changed(m_tab);
    m_had_focus_when_hidden = false;
    fill_window();
    m_window->show_pane();
    if (m_view)
        m_view->finish_window_move();
    if (m_tab.devtools_pane() == this)
        show_window_without_activating();
}

void DevToolsPane::move_beside_page()
{
    auto* window = m_window.data();
    m_window = nullptr;
    did_change_window();
    window->release_pane();
}

void DevToolsPane::show_window_without_activating()
{
    m_window->setAttribute(Qt::WA_ShowWithoutActivating);
    m_window->show();
    m_window->setAttribute(Qt::WA_ShowWithoutActivating, false);
}

void DevToolsPane::bring_to_front()
{
    if (is_docked()) {
        m_tab.activate_with_window();
    } else {
        m_window->show();
        bring_window_to_front(*m_window);
    }
    take_focus();
}

void DevToolsPane::give_focus_to_page()
{
    if (!is_docked())
        m_tab.activate_with_window();
    if (!is_docked() || has_focus())
        m_tab.view().setFocus(Qt::OtherFocusReason);
}

void DevToolsPane::user_did_resize_to(int size)
{
    // NB: A private window leaves no trace in the settings, as BrowserWindow has it.
    if (m_tab.browser_window().is_private() == WebView::IsPrivate::Yes)
        return;
    auto tab_settings = Application::settings().tab_settings();
    auto saved_size = static_cast<u16>(clamp(size, 0, NumericLimits<u16>::max()));
    if (takes_width())
        tab_settings.devtools_width = saved_size;
    else
        tab_settings.devtools_height = saved_size;
    Application::settings().set_tab_settings(tab_settings);
    for (auto* pane : all_panes()) {
        if (pane != this)
            pane->follow_settings();
    }
}

void DevToolsPane::load_tools()
{
    delete exchange(m_stopped_screen, nullptr);

    auto& window = m_tab.browser_window();
    m_view = new WebContentView(&content(), {}, {
                                                    .is_private = window.is_private(),
                                                    .maximum_frames_per_second = window.refresh_rate(),
                                                    .display_id = window.display_id(),
                                                    .high_dynamic_range_headroom = window.high_dynamic_range_headroom(),
                                                    .owner_view_id = m_tab.view().view_id(),
                                                    .id_of_page_host_in_hub = {},
                                                    .web_ui_host = "devtools"_string,
                                                    .is_tab = false,
                                                });
    m_view->setObjectName("LadybirdDevToolsView");
    tell_view_of_window();
    m_view->show_in_page_host_of_its_own();
#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    m_view->page_host()->set_clip_page_window_to_widget(true);
#endif
    content().layout()->addWidget(m_view);

    auto* dialogs = new PageDialogs(*m_view);
    m_view->on_top_level_navigation_commit = [dialogs](bool) { dialogs->did_commit_navigation(); };
    m_view->on_web_content_crashed = [this, dialogs](auto) {
        dialogs->did_crash();
        stop();
    };
    m_view->on_close = [this] { stop(); };

    m_cover_until_first_frame = new PageCover(m_view, PageCover::Color::OfPages);
    m_cover_until_first_frame->on_cover_color_change = [view = m_view](Optional<QColor> color) { view->set_page_cover_color(color); };
    m_view->add_floating_surface(*m_cover_until_first_frame, WebContentView::FloatingSurfaceStay::UntilDismissed);
    m_cover_until_first_frame->set_covers_page(true);

    m_view->load(URL::about_devtools());
}

void DevToolsPane::remove_tools()
{
    m_page = nullptr;
    m_cover_until_first_frame = nullptr;
    m_tab.set_is_paused_in_debugger(false);
    if (auto* view = exchange(m_view, nullptr)) {
        // NB: This can be running for something that the view just heard.
        view->on_web_content_crashed = nullptr;
        view->on_close = nullptr;
        content().layout()->removeWidget(view);
        view->hide();
        view->deleteLater();
    }
}

void DevToolsPane::stop()
{
    if (!m_view || m_is_closing)
        return;
    auto had_focus = has_focus();
    let_go_of_focus();
    remove_tools();

    m_stopped_screen = new QWidget(&content());
    m_stopped_screen->setObjectName("LadybirdDevToolsStoppedScreen");
    auto* layout = new QVBoxLayout(m_stopped_screen);
    layout->setSpacing(12);
    layout->addStretch(1);
    auto* label = new QLabel("Developer tools stopped", m_stopped_screen);
    label->setAlignment(Qt::AlignCenter);
    layout->addWidget(label);
    auto* buttons = new QHBoxLayout;
    buttons->setSpacing(8);
    buttons->addStretch(1);
    auto* close_button = new QPushButton("Close", m_stopped_screen);
    connect(close_button, &QPushButton::clicked, this, [this] { m_tab.close_devtools(); });
    buttons->addWidget(close_button);
    auto* reload_button = new QPushButton("Reload", m_stopped_screen);
    reload_button->setObjectName("LadybirdPrimaryButton");
    connect(reload_button, &QPushButton::clicked, this, [this] {
        // NB: The button goes away with its screen, and can't while it is still being clicked.
        QTimer::singleShot(0, this, [this] {
            if (m_view || m_is_closing)
                return;
            auto had_focus = has_focus();
            load_tools();
            if (had_focus)
                take_focus();
        });
    });
    buttons->addWidget(reload_button);
    buttons->addStretch(1);
    layout->addLayout(buttons);
    layout->addStretch(1);
    content().layout()->addWidget(m_stopped_screen);
    m_stopped_screen->setFocusProxy(reload_button);
    update_chrome_style();
    m_stopped_screen->show();

    if (had_focus)
        take_focus();
}

void DevToolsPane::page_did_open(DevToolsPage const& page)
{
    m_page = &page;
    m_page->send_dock_state(Application::settings().devtools_page_state(m_tab.browser_window().is_private()));
    m_page->attach(WebView::TakeOver::No);
    send_waiting_requests();

    if (!m_cover_until_first_frame)
        return;
    auto uncover = [this, view = m_view] {
        if (view != m_view || !m_cover_until_first_frame)
            return;
        m_view->remove_frame_notification_interest();
        m_view->remove_floating_surface(*m_cover_until_first_frame);
        m_cover_until_first_frame->set_covers_page(false);
        exchange(m_cover_until_first_frame, nullptr)->deleteLater();
    };
    // NB: The color keeps the page from being shown at all. The cover itself still hides it until the tools drew a frame.
    m_view->set_page_cover_color({});
    m_view->add_frame_notification_interest();
    connect(m_view, &WebContentView::frame_presented, this, uncover, static_cast<Qt::ConnectionType>(Qt::SingleShotConnection | Qt::QueuedConnection));
    QTimer::singleShot(LONGEST_WAIT_FOR_FIRST_FRAME_MS, m_view, uncover);
}

void DevToolsPane::page_did_close(DevToolsPage const& page)
{
    if (m_page != &page)
        return;
    m_page = nullptr;
    m_tab.set_is_paused_in_debugger(false);
}

void DevToolsPane::send_waiting_requests()
{
    if (!m_page)
        return;
    if (auto panel = exchange(m_panel_to_show, {}); panel.has_value())
        m_page->send_show_panel(*panel);
    if (exchange(m_wants_element_picker, false))
        m_page->send_start_picker();
}

void DevToolsPane::show_panel(Panel panel)
{
    m_panel_to_show = MUST(String::from_utf8(panel_id(panel)));
    m_shown_panel = m_panel_to_show;
    send_waiting_requests();
}

bool DevToolsPane::shows_panel(Panel panel) const
{
    return m_shown_panel == panel_id(panel);
}

void DevToolsPane::toggle_element_picker()
{
    m_wants_element_picker = !m_wants_element_picker;
    send_waiting_requests();
}

void DevToolsPane::send_debugger_command(StringView command)
{
    if (m_page)
        m_page->send_debugger_command(command);
}

void DevToolsPane::did_show_panel(String const& panel)
{
    if (panel.is_one_of("elements"sv, "console"sv, "network"sv, "sources"sv, "storage"sv, "layers"sv))
        m_shown_panel = panel;
}

void DevToolsPane::save_page_settings(String const& page_settings)
{
    auto is_private = m_tab.browser_window().is_private();
    Application::settings().set_devtools_page_state(page_settings, is_private);
    for (auto* pane : all_panes()) {
        if (pane != this && pane->m_page && pane->m_tab.browser_window().is_private() == is_private)
            pane->m_page->send_dock_state(page_settings);
    }
}

void DevToolsPane::did_detach(WebView::DevToolsDetachReason reason)
{
    if (m_is_closing)
        return;
    switch (reason) {
    case WebView::DevToolsDetachReason::TargetBecamePrivileged: {
        // The tools hold what an ordinary page gave them, so others take their place.
        auto had_focus = has_focus();
        m_panel_to_show = m_shown_panel;
        let_go_of_focus();
        remove_tools();
        load_tools();
        if (had_focus)
            take_focus();
        return;
    }
    case WebView::DevToolsDetachReason::TooMuchData:
    case WebView::DevToolsDetachReason::InvalidPacket:
        stop();
        return;
    case WebView::DevToolsDetachReason::TakenOver:
        // The page finds the tab in use, and offers to take it back.
        if (m_page)
            m_page->attach(WebView::TakeOver::No);
        return;
    case WebView::DevToolsDetachReason::TabClosed:
        m_tab.close_devtools();
        return;
    }
    VERIFY_NOT_REACHED();
}

bool DevToolsPane::has_focus() const
{
    auto* focus_widget = window()->focusWidget();
    return focus_widget && isAncestorOf(focus_widget);
}

void DevToolsPane::take_focus(Qt::FocusReason reason)
{
    focus_target().setFocus(reason);
}

QWidget& DevToolsPane::focus_target()
{
    if (m_view)
        return *m_view;
    if (m_stopped_screen)
        return *m_stopped_screen;
    return *this;
}

void DevToolsPane::will_hide()
{
    m_had_focus_when_hidden = has_focus();
    let_go_of_focus();
}

// NB: Qt moves the focus of a widget that hides to whatever comes next in the window.
void DevToolsPane::let_go_of_focus()
{
    if (has_focus())
        window()->focusWidget()->clearFocus();
}

void DevToolsPane::close()
{
    m_is_closing = true;
    if (auto* window = m_window.data()) {
        m_window = nullptr;
        window->release_pane();
    }
    remove_tools();
    hide();
    deleteLater();
}

void DevToolsPane::did_change_window()
{
    if (is_docked()) {
        setParent(&m_tab.browser_window().tab_widget().page_column());
        if (m_view) {
            tell_view_of_window();
            m_view->finish_window_move();
        }
    }
    update_chrome_style();
}

void DevToolsPane::tell_view_of_window()
{
    if (m_window) {
        m_window->update_view(*m_view);
        return;
    }
    auto& window = m_tab.browser_window();
    m_view->set_window_position({ window.x(), window.y() });
    m_view->set_window_size({ window.width(), window.height() });
    m_view->set_device_pixel_ratio(window.devicePixelRatio());
    m_view->set_display_metadata(window.display_id(), window.refresh_rate(), window.high_dynamic_range_headroom());
}

void DevToolsPane::update_chrome_style()
{
    auto palette = Theme::chrome_palette(m_tab.browser_window());
    auto const& colors = Theme::panel();
    palette.setColor(QPalette::Window, colors.page);
    palette.setColor(QPalette::WindowText, colors.text);
    setPalette(palette);
    if (m_window)
        m_window->update_chrome_style();
    // At the bottom, the handle continues the bar that heads the tools, which is a shade off their background.
    if (!takes_width())
        palette.setColor(QPalette::Window, ChromeStyle::mix(colors.page, colors.text, 0.04));
    resize_handle().setPalette(palette);
    if (m_stopped_screen) {
        m_stopped_screen->setStyleSheet(ChromeStyle::panel_button_style_sheet("QPushButton", "#LadybirdPrimaryButton")
            + qformatted("QLabel {{ color: {}; font-size: 13px; }}", ChromeStyle::style_sheet_color(Theme::panel().body)));
    }
}

}
