/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Matthew Costa <ucosty@gmail.com>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <AK/kmalloc.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWakeLock/DisplaySleepInhibitor.h>
#include <LibWebView/Application.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/URL.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BookmarkPopover.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/LadybirdButton.h>
#if defined(AK_OS_MACOS)
#    include <UI/Qt/MacWindow.h>
#endif
#include <UI/Qt/Menu.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/PagePrompts.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/SiteSettingsPopover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SuggestionProvider.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QAction>
#include <QApplication>
#include <QClipboard>
#include <QCursor>
#include <QDynamicPropertyChangeEvent>
#include <QFont>
#include <QFontMetrics>
#include <QHBoxLayout>
#include <QImage>
#include <QLabel>
#include <QMenu>
#include <QMimeData>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QPushButton>
#include <QResizeEvent>
#include <QTimer>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int HOVER_TEXT_CORNER_RADIUS = 4;
static constexpr int HOVER_TEXT_VERTICAL_PADDING = 2 + 1;

static constexpr int PRIVATE_SESSION_POPOVER_WIDTH = 320;
// How long a tab that was not loaded keeps its favicon shrunk while it waits for its first load to start.
static constexpr int LOAD_START_WAIT_FOR_SHRUNK_FAVICON_MS = 1000;

// The page's zoom, with buttons to change it and a way back to the default.
class ZoomPopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    ZoomPopover(QWidget* parent, QAction& zoom_level)
        : Popover(parent)
    {
        setAccessibleName("Page zoom");
        card().setObjectName("LadybirdZoomPopover");
        card().setFixedWidth(148);

        auto* layout = new QVBoxLayout(&card());
        layout->setContentsMargins(10, 10, 10, 8);
        layout->setSpacing(4);

        auto* controls = new QHBoxLayout;
        controls->setSpacing(6);
        auto make_button = [&](ChromeIcon icon, QString const& name, auto callback) {
            auto* button = new QPushButton(&card());
            button->setObjectName("LadybirdZoomButton");
            button->setIcon(create_chrome_icon(icon, Theme::panel().body));
            button->setIconSize({ 16, 16 });
            button->setFixedSize(28, 28);
            button->setAccessibleName(name);
            button->setToolTip(name);
            QObject::connect(button, &QPushButton::clicked, this, [this, callback] {
                callback(*this);
            });
            return button;
        };
        controls->addWidget(make_button(ChromeIcon::ZoomOut, "Zoom out", [](ZoomPopover& popover) { if (popover.on_zoom_out) popover.on_zoom_out(); }));

        auto* level = new QLabel(&card());
        level->setObjectName("LadybirdZoomLevel");
        level->setAlignment(Qt::AlignCenter);
        controls->addWidget(level, 1);
        auto update_level = [&zoom_level, level]() {
            level->setText(zoom_level.isVisible() && !zoom_level.text().isEmpty() ? zoom_level.text() : QStringLiteral("100%"));
        };
        QObject::connect(&zoom_level, &QAction::changed, level, update_level);
        update_level();

        controls->addWidget(make_button(ChromeIcon::NewTab, "Zoom in", [](ZoomPopover& popover) { if (popover.on_zoom_in) popover.on_zoom_in(); }));
        layout->addLayout(controls);

        auto* footer = new QHBoxLayout;
        footer->addStretch(1);
        auto* reset = new QPushButton("Reset", &card());
        reset->setObjectName("LadybirdPopoverLink");
        reset->setCursor(Qt::PointingHandCursor);
        QObject::connect(reset, &QPushButton::clicked, this, [this] {
            if (on_reset)
                on_reset();
        });
        footer->addWidget(reset);
        footer->addStretch(1);
        layout->addLayout(footer);
    }

    Function<void()> on_zoom_in;
    Function<void()> on_zoom_out;
    Function<void()> on_reset;
};

Tab::Tab(BrowserWindow* window, Optional<u64> hub_view_id, InitialTabState state)
    : QWidget(window)
    , WebView::SettingsObserver(Application::settings())
    , m_window(window)
{
    create_tab_shell();
    initialize(hub_view_id, AK::move(state));
}

Tab::Tab(BrowserWindow* window, DeferredTab deferred_tab)
    : QWidget(window)
    , WebView::SettingsObserver(Application::settings())
    , m_window(window)
    , m_title(deferred_tab.title)
    , m_favicon(deferred_tab.favicon)
    , m_session_tab_id(deferred_tab.session_tab_id)
    , m_deferred_tab(AK::move(deferred_tab))
{
    create_tab_shell();
}

void Tab::create_tab_shell()
{
    auto* tab_layout = new QBoxLayout(QBoxLayout::Direction::TopToBottom, this);
    tab_layout->setSpacing(0);
    tab_layout->setContentsMargins(0, 0, 0, 0);

    create_tab_context_menu();
}

void Tab::initialize(Optional<u64> hub_view_id, InitialTabState state)
{
    auto* tab_layout = static_cast<QBoxLayout*>(layout());

    auto view_initial_state = WebContentViewInitialState {
        .is_private = m_window->is_private(),
        .maximum_frames_per_second = m_window->refresh_rate(),
        .display_id = m_window->display_id(),
        .high_dynamic_range_headroom = m_window->high_dynamic_range_headroom(),
        .owner_view_id = {},
        .id_of_page_host_in_hub = m_window->tab_widget().page_host().id_in_hub(),
        .is_tab = true,
        .wait_for_window_report = state.wait_for_window_report,
        .duplicate = state.duplicate,
    };
    if (state.extension_values)
        view_initial_state.restore_extension_values_from = state.extension_values->source();

    m_view = new WebContentView(this, hub_view_id, AK::move(view_initial_state));
    if (state.extension_values) {
        if (m_view->view_id() != 0) {
            state.extension_values->did_restore();
        } else {
            // A failed request leaves the values with the UI until the view opens or the tab closes.
            m_extension_values_for_retry = AK::move(state.extension_values);
            auto did_open_view = [this] {
                m_extension_values_for_retry->did_restore();
                m_extension_values_for_retry.clear();
            };
            QObject::connect(m_view, &WebContentView::view_opened_on_retry, this, did_open_view, Qt::SingleShotConnection);
        }
    }
    // The window reports its geometry to its tabs as it is moved and resized, so a tab opened later has to be told
    // where the window stands now.
    m_view->set_window_position({ m_window->x(), m_window->y() });
    m_view->set_window_size({ m_window->width(), m_window->height() });
    m_page_dialogs = new PageDialogs(*m_view);
    m_page_dialogs->on_open = [this] {
        hide_hover_label();
        leave_fullscreen_to_ask_user();
    };
    m_page_dialogs->on_before_unload_prompt = [this] { m_window->raise_for_close_prompt(); };
    m_page_dialogs->on_before_unload_refused = [this] {
        if (auto on_decision = AK::move(m_on_close_decision))
            on_decision(*this, CloseDecision::Refused);
    };
    m_page_dialogs->page_icon = [this] { return favicon_on_panel(); };

    m_page_prompts = make<PagePrompts>(*this, *m_view, [this](Popover& popover) {
        move_popover_below(popover, site_settings_anchor(), m_window->toolbar().popover_alignment_toward_page());
    });
    m_page_prompts->on_open = [this] { leave_fullscreen_to_ask_user(); };

    // The window's toolbar holds the address field while it shows this tab.
    m_location_edit = new LocationEdit(this, Application::settings(), make<SuggestionProvider>(*this, m_window->is_private()));
    m_location_edit->hide();
    m_location_edit->installEventFilter(this);

    m_view->installEventFilter(this);

    m_hover_label = new HyperlinkLabel(this);
    m_hover_label->hide();
    m_hover_label->setContentsMargins(4, 2, 4, 2);
    m_hover_label->setAutoFillBackground(true);

    tab_layout->addWidget(m_view);

    // NB: A page can block many requests in a burst while it loads, so the open popover catches up with them at most
    //     ten times a second rather than for each one.
    m_content_blocking_update_timer = new QTimer(this);
    m_content_blocking_update_timer->setSingleShot(true);
    m_content_blocking_update_timer->setInterval(100);
    QObject::connect(m_content_blocking_update_timer, &QTimer::timeout, this, [this] {
        // NB: A page that is not from a website has no content blocking settings to show.
        if (m_site_settings_popover && m_site_settings_popover->isVisible() && m_site_settings_popover_origin.has_value())
            m_site_settings_popover->set_content_blocking(view().content_blocking_snapshot());
    });
    view().on_content_blocking_change = [this](auto const&) {
        if (m_site_settings_popover && m_site_settings_popover->isVisible() && !m_content_blocking_update_timer->isActive())
            m_content_blocking_update_timer->start();
    };

    // The star bookmarks the page, then shows the bookmark to name it or file it, rather than toggling it.
    auto* bookmark_action = &view().toggle_bookmark_action();
    QObject::connect(bookmark_action, &QAction::triggered, this, [this] { show_bookmark_popover(); });
    m_location_edit->set_trailing_action(bookmark_action);

    auto* zoom_level = &view().reset_zoom_action();
    m_location_edit->set_zoom_action(zoom_level);

    // The translate button shows the page's translation menu, rather than translating the page at once.
    m_location_edit->set_translate_action(&view().translate_action());

    view().on_performance_stats = [this](WebView::TabPerformanceStats const& stats) {
        m_performance_stats = stats;
        emit performance_stats_changed();
    };
    view().on_compositor_layers_change = [this](Compositing::CompositorLayersDescription const& layers) {
        m_compositor_layers = layers;
    };

    view().update_action_icons();
    update_chrome_style();

    m_location_edit->on_site_settings_requested = [this] {
        show_site_settings_popover();
    };
    m_location_edit->on_zoom_requested = [this, zoom_level] {
        show_zoom_popover(*zoom_level);
    };
    m_location_edit->on_translate_requested = [this] {
        show_translation_menu();
    };
    m_location_edit->on_display_sharing_menu_requested = [this] {
        show_display_sharing_menu();
    };

    QObject::connect(m_view, &WebContentView::crash_overlay_changed, this, [this] {
        update_tab_icon();
    });

    // NB: A tab that was discarded keeps its view until the event loop deletes it, and messages from the view that were
    //     on their way still arrive, but the tab is no longer one of the window's tabs.
    view().on_activate_tab = [this] {
        if (auto index = tab_index(); index >= 0)
            m_window->activate_tab(index);
    };

    view().on_activate_tab_and_window = [this] { activate_with_window(); };

    view().on_discard = [this](u64 generation) {
        m_window->discard_tab(*this, generation);
    };
    view().set_pinned(m_is_pinned);
    view().set_current_tab_of_window(m_window->current_tab() == this);

    view().on_close = [this] {
        auto index = tab_index();
        if (index < 0)
            return;
        if (m_window_is_closing)
            return;
        if (m_window->tab_count() == 1 && m_window->is_deciding_on_downloads()) {
            Application::the().last_page_closed_during_download_prompt([tab = QPointer { this }] {
                if (!tab || tab->tab_index() < 0)
                    return;
                auto& window = *tab->m_window;
                if (window.tab_count() == 1)
                    window.open_new_tab();
                window.definitely_close_tab(tab->tab_index());
            });
            return;
        }
        if (auto on_decision = AK::move(m_on_close_decision))
            on_decision(*this, CloseDecision::Approved);
        else
            m_window->definitely_close_tab(index);
    };

    view().on_request_web_compat_report_review = [this](WebCompatReportCapture capture) {
        auto& tab = m_window->new_tab_from_url(URL::about_blank(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_tab(*this));
        tab.view().on_close_web_compat_report_tab = [&tab] {
            tab.m_opener = nullptr;
            tab.view().on_close();
        };
        tab.view().review_web_compat_report(AK::move(capture));
        tab.enter_report_review(this, tr("Report Website Issue"));
    };

    // A review takes its screenshot on the page it reports, in the tab it was opened from, and comes back once done.
    view().on_request_web_compat_report_screenshot = [this](Function<void(QImage)> on_selected) {
        auto* reported_tab = m_opener.data();
        if (!reported_tab)
            return;
        // NB: Either tab may have moved to another window, and a discarded tab has no view until it is activated.
        reported_tab->activate_with_window();
        reported_tab->view().select_web_compat_report_screenshot(AK::move(on_selected), [review_tab = QPointer { this }] {
            if (review_tab)
                review_tab->activate_with_window();
        });
    };

    QObject::connect(m_view, &WebContentView::image_overlay_needs_update, this, &Tab::update_hover_label);

    view().on_link_hover = [this](auto const& url) {
        // A hover can arrive after hideEvent(). Showing the tooltip then can keep Qt running after the last window closed.
        if (!isVisible())
            return;
        m_hover_text = qstring_from_ak_string(url.to_byte_string());
        update_hover_label();
    };

    view().on_link_unhover = [this]() {
        hide_hover_label();
    };

    view().on_loading_state_change = [this](bool is_loading) {
        set_loading(is_loading);
    };
    WebView::ViewImplementation::NavigationListener search_listener;
    search_listener.on_load_start = [this](URL::URL const& url) {
        dismiss_location_bar_notification();
        if (!m_single_word_search.has_value() || m_single_word_search->search_url != url)
            return;
        auto search = m_single_word_search.release_value();
        HubConnection::the().async_view_check_single_word_search(view().view_id(), search.input, [tab = QPointer { this }, lookup_id = m_host_lookup.start()](auto reply) {
            if (!tab || reply.is_error())
                return;
            if (auto offer = tab->m_host_lookup.did_resolve(lookup_id, reply.release_value()); offer.has_value())
                tab->show_host_suggestion(*offer);
        });
    };
    search_listener.on_load_finish = [this](URL::URL const&) {
        if (m_host_lookup.awaiting_commit())
            dismiss_location_bar_notification();
    };
    view().add_navigation_listener(AK::move(search_listener));
    view().on_load_from_user_input = [this] {
        did_start_user_navigation();
    };
    set_loading(view().is_loading());

    view().on_top_level_navigation_commit = [this](bool commits_load) {
        m_is_waiting_for_response = false;
        if (auto offer = m_host_lookup.did_commit(commits_load); offer.has_value())
            show_host_suggestion(*offer);
        m_page_dialogs->did_commit_navigation();
    };

    view().on_url_change = [this](auto const& url) {
        if (!m_host_lookup.awaiting_commit())
            dismiss_location_bar_notification();
        m_location_edit->set_url(url);
    };

    m_location_edit->on_navigation = [this](auto input, auto destination) {
        location_edit_return_pressed(AK::move(input), AK::move(destination));
    };
    QObject::connect(m_location_edit, &LocationEdit::focus_return_requested, this, [this] {
        view().setFocus();
    });

    view().on_title_change = [this](auto const& title) {
        auto new_title = qstring_from_utf16_string(title);
        if (!m_is_loading && !m_title.isEmpty() && new_title != m_title && m_window->current_tab() != this)
            m_needs_attention = true;
        m_title = AK::move(new_title);
        update_tab_title();
    };

    view().on_favicon_change = [this](auto const& bitmap) {
        if (!bitmap.has_value()) {
            m_favicon = {};
            update_tab_icon();
            return;
        }

        auto qimage = image_from_bitmap(*bitmap);
        if (qimage.isNull())
            return;
        auto qpixmap = QPixmap::fromImage(qimage);
        if (qpixmap.isNull())
            return;

        m_favicon = favicon_with_rounded_corners(qpixmap);
        update_tab_icon();
    };

    view().on_web_content_crashed = [this](auto) {
        m_page_dialogs->did_crash();
        m_page_prompts->did_crash();
        set_is_paused_in_debugger(false);
        if (auto on_decision = AK::move(m_on_close_decision))
            on_decision(*this, CloseDecision::Interrupted);
    };

    view().on_state_change = [this](Hub::ViewState const& previous_state) {
        if (previous_state.url != view().url() || previous_state.extension_document_url != view().extension_document_url())
            emit url_changed();
        if (previous_state.page_mute_state != view().page_mute_state())
            emit audio_state_changed(tab_index());
        describe_display_sharing();
    };

    view().on_tab_indicator_change = [this](WebView::TabIndicator indicator, bool visible) {
        switch (indicator) {
        case WebView::TabIndicator::PlayingAudio:
            emit audio_state_changed(tab_index());
            break;
        case WebView::TabIndicator::UsingLocation:
            m_location_edit->set_in_use(indicator, visible);
            break;
        case WebView::TabIndicator::UsingMicrophone:
        case WebView::TabIndicator::UsingCamera:
            m_location_edit->set_in_use(indicator, visible);
            emit capture_in_use_changed();
            break;
        case WebView::TabIndicator::SharingDisplay:
            m_location_edit->set_in_use(indicator, visible);
            if (!visible && m_display_sharing_menu)
                m_display_sharing_menu->close();
            break;
        }
    };
    // The view may be capturing or sharing already, which is only told of again when that changes.
    m_location_edit->set_in_use(WebView::TabIndicator::UsingCamera, view().tab_indicator_visible(WebView::TabIndicator::UsingCamera));
    describe_display_sharing();
    m_location_edit->set_in_use(WebView::TabIndicator::SharingDisplay, view().tab_indicator_visible(WebView::TabIndicator::SharingDisplay));

    view().on_find_in_page = [this](auto current_match_index, auto const& total_match_count) {
        if (m_find_in_page)
            m_find_in_page->update_result_label(current_match_index, total_match_count);
    };

    view().on_restore_window = [this]() {
        m_window->showNormal();
    };

    view().on_reposition_window = [this](auto const& position) {
        m_window->move(position.x(), position.y());
    };

    view().on_resize_window = [this](auto const& size) {
        m_window->resize(size.width(), size.height());
    };

    view().on_maximize_window = [this]() {
        m_window->showMaximized();
    };

    view().on_minimize_window = [this]() {
        m_window->showMinimized();
    };

    view().on_fullscreen_window = [this]() {
        // NB: Only the tab on display goes full screen. A request from another tab came after the user moved on. And
        //     while the user is asked something, the address of the page stays in view.
        if (m_window->current_tab() != this || !m_window->fullscreen_mode().may_enter() || m_page_dialogs->is_asking_user() || m_page_prompts->is_asking_user()) {
            view().deny_fullscreen_window();
            return;
        }
        m_window->fullscreen_mode().enter(this);
    };

    view().on_exit_fullscreen_window = [this]() {
        m_window->fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::WebContent, this);
    };

    view().on_pointer_lock_notice = [this] {
        m_window->did_change_pointer_lock(*this);
    };

    view().on_screen_wake_lock_state_changed = [this](auto wake_lock_state) {
        set_screen_wake_lock_state(wake_lock_state);
    };
}

void Tab::create_tab_context_menu()
{
    // The application's reload action reloads the current tab, so this one is the tab's own, showing the same shortcuts.
    auto* reload_tab_action = create_action(*this, "Reload"sv, [this]() {
        if (is_loaded())
            view().reload();
    });
    set_shortcut_hint(*reload_tab_action, *Application::the().reload_action());

    auto* duplicate_tab_action = new QAction("&Duplicate Tab", this);
    QObject::connect(duplicate_tab_action, &QAction::triggered, this, [this]() {
        m_window->duplicate_tab(*this);
    });

    m_pin_tab_action = new QAction("&Pin Tab", this);
    QObject::connect(m_pin_tab_action, &QAction::triggered, this, [this]() {
        if (m_is_pinned)
            m_window->unpin_tab(*this);
        else
            m_window->pin_tab(*this);
    });

    auto* new_tab_action = new QAction(this);
    QObject::connect(new_tab_action, &QAction::triggered, this, [this]() {
        m_window->open_new_tab(BrowserWindow::TabLocation::after_tab(*this));
    });

    auto* mute_tab_action = new QAction("&Mute Tab", this);
    QObject::connect(mute_tab_action, &QAction::triggered, this, [this]() {
        if (is_loaded())
            view().toggle_page_mute_state();
    });

    auto* unload_tab_action = new QAction("&Unload Tab", this);
    QObject::connect(unload_tab_action, &QAction::triggered, this, [this]() {
        m_window->unload_tab(*this);
    });

    auto* move_to_new_window_action = new QAction("Move to New &Window", this);
    QObject::connect(move_to_new_window_action, &QAction::triggered, this, [this]() {
        m_window->detach_tab_to_new_window(tab_index(), m_window->mapToGlobal(QPoint(m_window->width() / 4, m_window->height() / 4)));
    });

    auto* copy_link_action = new QAction("Copy &Link", this);
    QObject::connect(copy_link_action, &QAction::triggered, this, [this]() {
        QGuiApplication::clipboard()->setText(qstring_from_ak_string(url().serialize()));
    });

    auto* close_tab_action = new QAction("&Close Tab", this);
    // NB: The shortcuts belong to the application's actions. The menu only shows them.
    close_tab_action->setShortcut(QKeySequence(QKeySequence::Close));
    close_tab_action->setShortcutContext(Qt::WidgetShortcut);
    close_tab_action->setShortcutVisibleInContextMenu(true);
    QObject::connect(close_tab_action, &QAction::triggered, this, [this]() {
        request_close();
    });

    auto* close_following_tabs_action = new QAction(this);
    QObject::connect(close_following_tabs_action, &QAction::triggered, this, [this]() {
        m_window->request_to_close_tabs(*this, BrowserWindow::TabsToClose::Following);
    });

    auto* close_other_tabs_action = new QAction("Cl&ose Other Tabs", this);
    QObject::connect(close_other_tabs_action, &QAction::triggered, this, [this]() {
        m_window->request_to_close_tabs(*this, BrowserWindow::TabsToClose::Other);
    });

    m_context_menu = new QMenu("Context menu", this);
    m_context_menu->addAction(new_tab_action);
    m_context_menu->addSeparator();
    m_context_menu->addAction(reload_tab_action);
    m_context_menu->addAction(duplicate_tab_action);
    m_context_menu->addAction(m_pin_tab_action);
    m_context_menu->addAction(mute_tab_action);
    m_context_menu->addAction(unload_tab_action);
    m_context_menu->addSeparator();
    m_context_menu->addAction(move_to_new_window_action);
    m_context_menu->addAction(copy_link_action);
    m_context_menu->addSeparator();
    m_context_menu->addAction(close_tab_action);
    m_context_menu->addAction(close_other_tabs_action);
    m_context_menu->addAction(close_following_tabs_action);
    m_context_menu->addSeparator();
    m_context_menu->addAction(Application::the().reopen_recently_closed_tab_action());

    QObject::connect(m_context_menu, &QMenu::aboutToShow, this, [this, new_tab_action, reload_tab_action, close_following_tabs_action, mute_tab_action, unload_tab_action, move_to_new_window_action]() {
        auto is_horizontal = m_window->tab_widget().tab_bar()->tab_layout() == TabLayout::Horizontal;
        new_tab_action->setText(is_horizontal ? "New Tab to the &Right" : "New Tab &Below");
        close_following_tabs_action->setText(is_horizontal ? "Close Tabs to the R&ight" : "Close Tabs B&elow");

        // A tab that hasn't loaded has no page to reload or mute yet.
        reload_tab_action->setEnabled(is_loaded());
        mute_tab_action->setEnabled(is_loaded());
        mute_tab_action->setText(is_loaded() && view().page_mute_state() == Web::HTML::MuteState::Muted ? "Un&mute Tab" : "&Mute Tab");
        m_pin_tab_action->setEnabled(m_is_pinned || can_be_pinned());
        move_to_new_window_action->setEnabled(m_window->tab_count() > 1);

        // The process hosting the tab exits only once every tab it hosts is unloaded, so those tabs go together. A
        // tab that the user sees, or one that can't be unloaded, keeps the process, so then unloading frees nothing.
        auto other_view_ids = m_window->other_tabs_to_unload_with(*this);
        unload_tab_action->setEnabled(other_view_ids.has_value());
        auto other_tab_count = other_view_ids.has_value() ? other_view_ids->size() : 0;
        if (other_tab_count == 0)
            unload_tab_action->setText("&Unload Tab");
        else if (other_tab_count == 1)
            unload_tab_action->setText("&Unload This and 1 Other Tab from the Same Site");
        else
            unload_tab_action->setText(QString("&Unload This and %1 Other Tabs from the Same Site").arg(other_tab_count));

        if (is_loaded()) {
            auto request_id = allocate_browser_menu_request_id();
            auto response = HubConnection::the().send_sync_but_allow_failure<Messages::HubServer::ViewTabMenuItems>(view().view_id(), request_id);
            add_extension_menus(*m_context_menu, view(), ExtensionMenuLocation::Tab, response ? response->take_menus() : Vector<WebView::ExtensionMenu> {}, request_id);
        }
    });
}

// The window's toolbar can hold the address field while the tab goes away with the window.
Tab::~Tab()
{
    if (m_deferred_tab.has_value() && m_deferred_tab->discarded_tab_state_id.has_value())
        WebContentView::forget_state_of_discarded_tab(*m_deferred_tab->discarded_tab_state_id);
    if (m_deferred_tab.has_value()) {
        if (auto const* navigation = m_deferred_tab->first_load.get_pointer<Web::HTML::PreparedNavigationDescriptor>())
            WebContentView::release_held_navigation(navigation->navigation_id);
    }
    delete m_location_edit;
    delete m_devtools_pane;
}

void Tab::park_location_editing()
{
    // A tab that hasn't loaded has no omnibox yet, so it has no editing session to park.
    if (!is_loaded())
        return;
    m_location_edit->park_editing_session();
}

void Tab::ensure_loaded()
{
    if (is_loaded())
        return;

    // The view starts out blank. Keep the destination URL through loaded() so the window can lay out the tab for it.
    auto deferred_url = m_deferred_tab->url;
    auto history = AK::move(m_deferred_tab->history);
    auto discarded_tab_state_id = m_deferred_tab->discarded_tab_state_id;
    auto first_load = AK::move(m_deferred_tab->first_load);
    initialize({}, { .extension_values = AK::move(m_deferred_tab->extension_values) });
    if (m_deferred_tab->allow_scripts_to_close)
        view().allow_scripts_to_close();
    m_favicon_shrunk_until_loaded = true;
    // NB: The view tells that its load started only later. Should no load start by then, the favicon grows back.
    QTimer::singleShot(LOAD_START_WAIT_FOR_SHRUNK_FAVICON_MS, this, [this] {
        if (m_is_loading || !m_favicon_shrunk_until_loaded)
            return;
        m_favicon_shrunk_until_loaded = false;
        emit loading_changed();
    });

    if (discarded_tab_state_id.has_value())
        view().restore_state_of_discarded_tab(*discarded_tab_state_id);

    if (m_session_tab_id.has_value())
        view().set_session_tab_id(*m_session_tab_id);
    emit loaded();
    m_deferred_tab.clear();

    if (auto* navigation = first_load.get_pointer<Web::HTML::PreparedNavigationDescriptor>()) {
        view().load(AK::move(*navigation));
        return;
    }
    if (auto* url = first_load.get_pointer<URL::URL>()) {
        navigate(*url);
        return;
    }

    if (!history.has_value() && m_session_tab_id.has_value())
        history = m_window->session().load_tab_history(*m_session_tab_id);
    if (!history.has_value() || view().restore_session_history_from_snapshot(history.release_value()).is_error())
        navigate(deferred_url);
}

URL::URL Tab::url() const
{
    if (m_deferred_tab.has_value())
        return m_deferred_tab->url;
    return view().deferred_first_load().value_or(view().url());
}

bool Tab::is_new_tab_page() const
{
    auto const& configured = Application::settings().new_tab_page_url();
    if (!URL::is_extension_scheme(configured.scheme()) && url() == configured)
        return true;

    if (is_loaded() && view().extension_document_url().has_value())
        return is_new_tab_page_url(*view().extension_document_url());
    return is_new_tab_page_url(url());
}

bool Tab::is_new_tab_page_url(URL::URL const& url) const
{
    auto const& configured = Application::settings().new_tab_page_url();
    if (!URL::is_extension_scheme(configured.scheme()) && url == configured)
        return true;

    auto page = configured;
    if (auto* hub = HubConnection::the_if_connected(); hub && hub->new_tab_page_override().has_value() && WebView::Settings::allows_new_tab_page_override(m_window->is_private(), configured))
        page = *hub->new_tab_page_override();
    return URL::is_extension_scheme(page.scheme()) && url.equals(page, URL::ExcludeFragment::Yes);
}

Optional<SessionTabId> Tab::session_tab_id() const
{
    // A loaded tab's view holds the ID it reports its state under.
    if (is_loaded())
        return view().session_tab_id();
    return m_session_tab_id;
}

void Tab::set_session_tab_id(SessionTabId session_tab_id)
{
    m_session_tab_id = session_tab_id;
    if (is_loaded())
        view().set_session_tab_id(session_tab_id);
}

void Tab::clear_session_tab_id()
{
    m_session_tab_id.clear();
    if (is_loaded())
        view().clear_session_tab_id();
}

void Tab::focus_location_editor(FocusRingTransition focus_ring_transition)
{
    if (!is_loaded())
        return;

#if defined(AK_OS_MACOS)
    make_appkit_window_first_responder(*m_location_edit);
#endif
    m_location_edit->setFocus();
    if (focus_ring_transition == FocusRingTransition::Immediate)
        m_location_edit->show_focus_ring_at_once();
    m_location_edit->selectAll();
    m_location_edit->show_autocomplete();
}

u64 Tab::next_background_tab_batch()
{
    static u64 s_last_batch = 0;
    return ++s_last_batch;
}

void Tab::activate_with_window()
{
    auto index = tab_index();
    if (index < 0)
        return;
    m_window->activate_tab(index);
    m_window->bring_to_front();
}

void Tab::set_window(BrowserWindow& window)
{
    if (&window == m_window)
        return;

    // Background tab batches belong to a single window.
    m_background_tab_batch.clear();
    if (auto on_decision = AK::move(m_on_close_decision))
        on_decision(*this, CloseDecision::Interrupted);
    if (!is_loaded()) {
        m_window = &window;
        return;
    }

    m_window = &window;
    view().update_action_icons();

    // The tab's pages hold the geometry of the window that hosted them until now.
    m_view->set_window_position({ window.x(), window.y() });
    m_view->set_window_size({ window.width(), window.height() });
    if (m_devtools_pane)
        m_devtools_pane->did_change_window();
}

// These are the keys that the developer tools take as well.
static Optional<StringView> debugger_command_for_key(QKeyEvent const& event)
{
    auto modifiers = event.modifiers() & ~Qt::KeypadModifier;
    if (modifiers == Qt::ShiftModifier && event.key() == Qt::Key_F11)
        return "step-out"sv;
    if (modifiers != Qt::NoModifier)
        return {};
    switch (event.key()) {
    case Qt::Key_F8:
        return "resume"sv;
    case Qt::Key_F10:
        return "step-over"sv;
    case Qt::Key_F11:
        return "step-into"sv;
    default:
        return {};
    }
}

void Tab::request_devtools(DevToolsRequest request)
{
    using Panel = DevToolsPane::Panel;

    if (!is_loaded() || m_view->view_id() == 0)
        return;

    auto is_toggle = first_is_one_of(request, DevToolsRequest::Toggle, DevToolsRequest::ToggleConsole);
    if (is_toggle && m_devtools_pane && m_devtools_pane->isVisible()) {
        // A window that the user is not in comes to the front first.
        auto is_in_front = m_devtools_pane->is_docked() || m_devtools_pane->isActiveWindow();
        if (is_in_front && (request == DevToolsRequest::Toggle || (m_devtools_pane->has_focus() && m_devtools_pane->shows_panel(Panel::Console)))) {
            close_devtools();
            return;
        }
    }

    // NB: The page has the whole window to itself in full screen.
    auto is_docked = m_devtools_pane ? m_devtools_pane->is_docked() : !Application::settings().tab_settings().devtools_in_window;
    if (is_docked && m_window->current_tab() == this && m_window->fullscreen_mode().is_api_fullscreen())
        m_window->fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);

    if (!m_devtools_pane) {
        m_devtools_pane = new DevToolsPane(*this);
        m_window->tab_widget().devtools_pane_changed(*this);
        if (!is_docked)
            m_devtools_pane->show_window_without_activating();
    }

    switch (request) {
    case DevToolsRequest::Toggle:
        break;
    case DevToolsRequest::SelectElement:
        // The focus goes to the page, where Escape ends the selection.
        if (!m_view->is_node_picker_active())
            m_devtools_pane->give_focus_to_page();
        m_devtools_pane->toggle_element_picker();
        return;
    case DevToolsRequest::ToggleConsole:
        m_devtools_pane->show_panel(Panel::Console);
        break;
    case DevToolsRequest::ShowElements:
        m_devtools_pane->show_panel(Panel::Elements);
        break;
    }
    if (!is_docked)
        m_devtools_pane->bring_to_front();
    else if (m_window->current_tab() == this)
        m_devtools_pane->take_focus();
}

DevToolsPane* Tab::devtools_pane() const
{
    return m_devtools_pane;
}

void Tab::close_devtools()
{
    if (!m_devtools_pane)
        return;
    if (m_devtools_pane->is_docked() && m_devtools_pane->has_focus())
        m_view->setFocus(Qt::OtherFocusReason);
    auto pane = exchange(m_devtools_pane, nullptr);
    m_window->tab_widget().devtools_pane_changed(*this);
    pane->close();
}

void Tab::close_devtools_window()
{
    if (m_devtools_pane && !m_devtools_pane->is_docked())
        close_devtools();
}

void Tab::set_is_paused_in_debugger(bool is_paused)
{
    if (!is_paused) {
        m_view->on_key_press_while_paused = nullptr;
        return;
    }
    m_view->on_key_press_while_paused = [this](QKeyEvent const& event) {
        auto command = debugger_command_for_key(event);
        if (command.has_value() && m_devtools_pane)
            m_devtools_pane->send_debugger_command(*command);
    };
}

bool Tab::can_be_pinned() const
{
    return !has_pending_close_request();
}

void Tab::set_pinned(bool pinned)
{
    m_is_pinned = pinned;
    m_pin_tab_action->setText(pinned ? "Un&pin Tab" : "&Pin Tab");
    if (is_loaded())
        view().set_pinned(pinned);
}

void Tab::navigate(URL::URL const& url)
{
    view().load_from_user_input(url);
}

void Tab::did_start_user_navigation()
{
    view().cancel_external_url_from_address_bar();
    dismiss_location_bar_notification();
    m_single_word_search.clear();
    m_window->on_tab_navigated_by_user(*this);
}

void Tab::dismiss_location_bar_notification()
{
    m_host_lookup.cancel();
    if (m_location_bar_notification) {
        m_location_bar_notification->hide();
        m_location_bar_notification->deleteLater();
        m_location_bar_notification = nullptr;
    }
}

void Tab::show_location_bar_notification(QString const& message, Vector<NotificationBar::Button> buttons, Function<void()> on_link)
{
    m_location_bar_notification = new NotificationBar(*this, message, AK::move(buttons), [this] { dismiss_location_bar_notification(); }, AK::move(on_link));
    static_cast<QBoxLayout*>(layout())->insertWidget(0, m_location_bar_notification);
    m_location_bar_notification->show();
}

void Tab::show_host_suggestion(URL::URL const& url)
{
    auto address = qstring_from_ak_string(url.serialize()).toHtmlEscaped();
    auto message = QStringLiteral("Did you mean to go to <a href=\"%1\">%1</a>?").arg(address);
    show_location_bar_notification(message, {}, [this, url] { navigate(url); });
}

void Tab::show_location_bar_error(QString const& message)
{
    Vector<NotificationBar::Button> buttons;
    buttons.append({ QStringLiteral("Choose a search engine…"), [this] { navigate(WebView::search_settings_url()); } });
    show_location_bar_notification(message, AK::move(buttons));
}

void Tab::location_edit_return_pressed(String input, WebView::OmniboxDestination destination)
{
    if (input.is_empty())
        return;

    did_start_user_navigation();

    auto load = [this](URL::URL const& url) {
        view().set_next_history_visit_transition(WebView::HistoryVisitTransition::Omnibox);
        view().load(url);
    };
    destination.visit(
        [&](WebView::OmniboxNavigation const& navigation) {
            load(navigation.url);
        },
        [&](WebView::OmniboxSearch const& search) {
            if (WebView::single_label_hostname(input).has_value())
                m_single_word_search = SingleWordSearch { search.url, input };
            load(search.url);
        },
        [&](WebView::OmniboxExternalURL const& external) {
            m_location_edit->set_url(view().displayed_url());
            view().open_external_url_from_address_bar(external.url, [tab = QPointer { this }, load, input, fallback_search_url = external.fallback_search_url] {
                if (!tab)
                    return;
                if (fallback_search_url.has_value())
                    load(*fallback_search_url);
                else
                    tab->show_location_bar_error(QStringLiteral("No application is available to open “%1”.").arg(qstring_from_ak_string(input)));
            });
        },
        [&](Empty) {
            m_location_edit->set_url(view().displayed_url());
            show_location_bar_error(QStringLiteral("Unable to create a search URL for “%1”.").arg(qstring_from_ak_string(input)));
        });
    view().setFocus();
}

// The browser's own pages have favicons in a single color, which take the color of the chrome's icons.
QIcon Tab::favicon() const
{
    if (url().scheme() != "about"sv)
        return m_favicon;
    return favicon_in_color(m_favicon, Theme::single_color_favicon(*this));
}

// On a panel, a favicon in a single color takes the color of the panel's icons instead.
QIcon Tab::favicon_on_panel() const
{
    if (url().scheme() != "about"sv)
        return m_favicon;
    return favicon_in_color(m_favicon, Theme::panel().body);
}

// A tab whose page crashed shows a warning in place of its favicon.
QIcon Tab::tab_icon() const
{
    if (is_loaded() && view().crash_overlay_active())
        return create_chrome_icon(ChromeIcon::Warning, Theme::chrome(*this).warning);
    return favicon();
}

QString Tab::title() const
{
    auto title = m_fixed_title.value_or(m_title);
    // A blank page is what a new tab shows, so it is called a new tab.
    if (!m_fixed_title.has_value() && (title.isEmpty() || title == QStringLiteral("about:blank")) && url() == URL::about_blank())
        title = "New Tab";
    if (!is_loaded() || !Application::settings().config_variable_as_bool(WebView::ConfigVariableID::ShowWebContentProcessIDInTabTitle))
        return title;

    return QString("%1 [%2]").arg(title).arg(view().web_content_pid());
}

// A tab opened only for a review shows it over a blank page, under the review's own title if it has one, and closing it
// goes back to the tab it was opened from. That lasts until the user takes the tab somewhere else. The tab starts out
// loading about:blank, which is not somewhere else, but any page loaded after that is, about:blank included.
void Tab::enter_report_review(Tab* opener, Optional<QString> title)
{
    VERIFY(!m_report_review_navigation_listener.has_value());
    m_opener = opener;
    m_fixed_title = AK::move(title);
    update_tab_title();

    WebView::ViewImplementation::NavigationListener listener;
    listener.on_load_start = [this](URL::URL const& url) {
        if (m_has_loaded_report_review_page || url != URL::about_blank())
            leave_report_review();
    };
    listener.on_load_finish = [this](URL::URL const&) { m_has_loaded_report_review_page = true; };
    m_report_review_navigation_listener = view().add_navigation_listener(AK::move(listener));
}

void Tab::forget_opener_if_unrelated_to(Tab const& other)
{
    // NB: A report review takes its screenshots in the tab that opened it.
    if (is_in_report_review())
        return;
    if (&other != m_opener && other.opener() != this && other.opener() != m_opener)
        m_opener = nullptr;
}

void Tab::did_replace_tab(Tab const& old_tab, Tab& new_tab)
{
    if (m_opener == &old_tab)
        m_opener = &new_tab;
}

// A report on its way keeps being sent, as it does when the tab closes.
void Tab::leave_report_review()
{
    if (!m_report_review_navigation_listener.has_value())
        return;

    view().leave_report_review();
    m_opener = nullptr;
    m_fixed_title.clear();
    update_tab_title();

    // The view is still telling its listeners about this navigation, so the listener goes once it is done.
    QTimer::singleShot(0, this, [this, listener = m_report_review_navigation_listener.release_value()] {
        view().remove_navigation_listener(listener);
    });
}

void Tab::update_tab_title()
{
    emit title_changed(tab_index(), title());
}

void Tab::tab_settings_changed()
{
    if (!is_loaded())
        return;

    view().update_action_icons();
}

void Tab::config_variable_changed(WebView::ConfigVariableID variable)
{
    if (!is_loaded())
        return;

    if (variable == WebView::ConfigVariableID::ShowWebContentProcessIDInTabTitle)
        update_tab_title();
}

qreal Tab::loading_ring_opacity() const
{
    if (m_is_loading)
        return 1;
    if (!m_load_finished_clock.isValid())
        return 0;
    auto elapsed = static_cast<qreal>(m_load_finished_clock.elapsed());
    return max(0.0, 1 - (elapsed / Motion::FAST));
}

qreal Tab::loading_favicon_shrink() const
{
    if (!is_loaded() || m_favicon_shrunk_until_loaded)
        return 1;
    if (!m_is_loading)
        return loading_ring_opacity();
    auto elapsed = static_cast<qreal>(m_load_started_clock.elapsed());
    return Motion::enter_easing().valueForProgress(min(1.0, elapsed / Motion::BASE));
}

void Tab::set_loading(bool is_loading)
{
    if (m_is_loading == is_loading)
        return;

    m_is_loading = is_loading;
    m_is_waiting_for_response = is_loading;
    if (is_loading) {
        m_load_started_clock.start();
    } else {
        m_favicon_shrunk_until_loaded = false;
        m_load_finished_clock.start();
    }
    emit loading_changed();
}

void Tab::update_tab_icon()
{
    auto index = tab_index();
    if (index < 0)
        return;
    emit favicon_changed(index, tab_icon());
}

void Tab::open_file()
{
    Application::choose_file_to_open(this, view().is_private(), [this](URL::URL url) {
        navigate(url);
    });
}

int Tab::tab_index()
{
    return m_window->tab_index(this);
}

void Tab::set_screen_wake_lock_state(Web::ScreenWakeLockState wake_lock_state)
{
    switch (wake_lock_state) {
    case Web::ScreenWakeLockState::Released:
        m_screen_display_sleep_inhibitor.clear();
        break;
    case Web::ScreenWakeLockState::Acquired:
        if (m_screen_display_sleep_inhibitor.has_value())
            break;
        m_screen_display_sleep_inhibitor = WakeLock::DisplaySleepInhibitor::create(WebView::sleep_inhibition_reason("Playing video"sv, url(), view().is_private()));
        break;
    }
}

void Tab::leave_fullscreen_to_ask_user()
{
    m_window->fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI, this);
}

void Tab::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    if (isVisible())
        did_get_real_size();
    if (!is_loaded())
        return;

    if (!m_hover_text.isEmpty())
        update_hover_label();
}

void Tab::hideEvent(QHideEvent* event)
{
    QWidget::hideEvent(event);
    if (!is_loaded())
        return;

    hide_hover_label();
    m_page_prompts->host_visibility_changed();
}

void Tab::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);
    if (m_page_prompts)
        m_page_prompts->host_visibility_changed();
}

void Tab::update_hover_label()
{
    if (m_hover_text.isEmpty())
        return;
    m_hover_text_is_on_right = hover_text_belongs_on_right(m_view->mapFromGlobal(QCursor::pos()));
    auto text = QFontMetrics(m_hover_label->font()).elidedText(m_hover_text, Qt::ElideRight, width() / 2 - 10);

    // NB: Where the view can stack the text above the page itself, it stays inside the window and costs the page
    //     nothing. A tooltip is a window of its own instead, which can stick out of the browser window.
    auto image = render_hover_text(text);
    auto size = image.deviceIndependentSize().toSize();
    QPoint position { m_hover_text_is_on_right ? m_view->width() - size.width() : 0, m_view->height() - size.height() };
    if (m_view->show_image_over_page(ImageOverPage::HoveredLink, image, position)) {
        m_hover_text_is_over_page = true;
        m_hover_label->hide();
        return;
    }
    if (m_hover_text_is_over_page) {
        m_view->hide_image_over_page(ImageOverPage::HoveredLink);
        m_hover_text_is_over_page = false;
    }

    update_chrome_style();
    m_hover_label->setText(text);
    // NB: The label adds room of its own around the text, so only its size hint is wide enough for the whole text.
    size = m_hover_label->sizeHint();
    position = { m_hover_text_is_on_right ? m_view->width() - size.width() : 0, m_view->height() - size.height() };
    m_hover_label->resize(size);
    m_hover_label->move(m_view->mapToGlobal(position));
    m_hover_label->raise();
    m_hover_label->show();
}

void Tab::hide_hover_label()
{
    m_hover_text = {};
    if (m_hover_text_is_over_page) {
        m_view->hide_image_over_page(ImageOverPage::HoveredLink);
        m_hover_text_is_over_page = false;
    }
    m_hover_label->hide();
}

// NB: This looks only at the pointer and not at the width of the text, so that links with URLs of different lengths
//     all put the text on the same side. The text is at most half as wide as the tab, so it stays clear of the
//     pointer.
bool Tab::hover_text_belongs_on_right(QPoint pointer) const
{
    // NB: Text on the right returns only when the pointer is clearly away, so it can't flip at the edge of the strip.
    auto text_height = QFontMetrics { m_hover_label->font() }.height() + 2 * HOVER_TEXT_VERTICAL_PADDING;
    auto strip_height = m_hover_text_is_on_right ? 2 * text_height : text_height;
    return pointer.y() >= m_view->height() - strip_height && pointer.x() < m_view->width() / 2;
}

// Paints the hover text the way the hover label's style sheet does. It sits in a bottom corner of the page, and only
// its corner toward the page is rounded.
QImage Tab::render_hover_text(QString const& text) const
{
    static constexpr int horizontal_padding = 4 + 1;

    QFontMetrics metrics { m_hover_label->font() };
    QSize size { metrics.horizontalAdvance(text) + 2 * horizontal_padding, metrics.height() + 2 * HOVER_TEXT_VERTICAL_PADDING };
    auto device_pixel_ratio = devicePixelRatioF();
    QImage image { size * device_pixel_ratio, QImage::Format_ARGB32_Premultiplied };
    image.setDevicePixelRatio(device_pixel_ratio);
    image.fill(Qt::transparent);

    auto palette = Theme::chrome_palette(*this);
    QPainter painter { &image };
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setPen(ChromeStyle::chrome_border(palette));
    painter.setBrush(ChromeStyle::chrome_surface(palette));
    auto rect = QRectF { QPointF {}, size }.adjusted(0.5, 0.5, -0.5, -0.5);
    QPainterPath path;
    path.moveTo(rect.bottomLeft());
    if (m_hover_text_is_on_right) {
        path.lineTo(rect.left(), rect.top() + HOVER_TEXT_CORNER_RADIUS);
        path.arcTo(rect.left(), rect.top(), 2 * HOVER_TEXT_CORNER_RADIUS, 2 * HOVER_TEXT_CORNER_RADIUS, 180, -90);
        path.lineTo(rect.topRight());
    } else {
        path.lineTo(rect.topLeft());
        path.lineTo(rect.right() - HOVER_TEXT_CORNER_RADIUS, rect.top());
        path.arcTo(rect.right() - 2 * HOVER_TEXT_CORNER_RADIUS, rect.top(), 2 * HOVER_TEXT_CORNER_RADIUS, 2 * HOVER_TEXT_CORNER_RADIUS, 90, -90);
    }
    path.lineTo(rect.bottomRight());
    path.closeSubpath();
    painter.drawPath(path);
    painter.setFont(m_hover_label->font());
    painter.setPen(ChromeStyle::chrome_text(palette));
    painter.drawText(QRect { QPoint {}, size }, Qt::AlignCenter, text);
    return image;
}

bool Tab::event(QEvent* event)
{
    if ((event->type() == QEvent::WindowActivate || event->type() == QEvent::WindowDeactivate) && is_loaded()) {
        // An inactive window's toolbar icons drop to the muted color.
        view().update_action_icons();
        m_page_prompts->host_visibility_changed();
    }

    if (event->type() == QEvent::PaletteChange) {
        update_tab_icon();
        if (is_loaded()) {
            update_chrome_style();
            view().update_action_icons();
        }
    }

    return QWidget::event(event);
}

bool Tab::eventFilter(QObject* watched, QEvent* event)
{
    // NB: The hover text lets the pointer through, so it moves aside when the pointer comes near it.
    if (watched == m_view && event->type() == QEvent::MouseMove && !m_hover_text.isEmpty()
        && hover_text_belongs_on_right(static_cast<QMouseEvent*>(event)->position().toPoint()) != m_hover_text_is_on_right)
        update_hover_label();
    if (watched == m_view && (event->type() == QEvent::Resize || event->type() == QEvent::Move)) {
        if (m_find_in_page && m_find_in_page->isVisible())
            m_find_in_page->reposition();
    }
    if (watched == m_location_edit && event->type() == QEvent::DynamicPropertyChange && static_cast<QDynamicPropertyChangeEvent*>(event)->propertyName() == "autocompleteOpen")
        m_view->set_suggestions_over_page(m_location_edit->property("autocompleteOpen").toBool());
    return QWidget::eventFilter(watched, event);
}

void Tab::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;
    m_is_updating_chrome_style = true;
    if (m_page_prompts)
        m_page_prompts->update_chrome_style();
    auto hover_surface = ChromeStyle::style_sheet_color(ChromeStyle::chrome_surface(Theme::chrome_palette(*this)));
    auto hover_border = ChromeStyle::style_sheet_color(ChromeStyle::chrome_border(Theme::chrome_palette(*this)));
    auto hover_text = ChromeStyle::style_sheet_color(ChromeStyle::chrome_text(Theme::chrome_palette(*this)));
    // NB: Only the corner toward the page is rounded. Setting a style sheet repolishes the label, even if unchanged.
    auto hover_label_style = qformatted("background: {}; color: {}; border: 1px solid {}; border-top-{}-radius: {}px;",
        hover_surface, hover_text, hover_border, m_hover_text_is_on_right ? "left" : "right", HOVER_TEXT_CORNER_RADIUS);
    if (m_hover_label->styleSheet() != hover_label_style)
        m_hover_label->setStyleSheet(hover_label_style);
    m_is_updating_chrome_style = false;
}

void Tab::show_translation_menu()
{
    if (!m_translation_menu) {
        m_translation_menu = new QMenu("Translation", this);
        view().populate_translation_menu(*m_translation_menu);
        m_location_edit->follow_translation_menu(*m_translation_menu);
    }
    auto& button = m_location_edit->translate_button();
    auto x = m_window->toolbar().menu_offset_toward_page(*m_translation_menu, button.width());
    m_translation_menu->popup(button.mapToGlobal(QPoint { x, button.height() }));
}

void Tab::describe_display_sharing()
{
    m_location_edit->describe_in_use(WebView::TabIndicator::SharingDisplay, view().display_sharing_text(), view().display_sharing_tool_tip());
}

void Tab::show_display_sharing_menu()
{
    if (!m_display_sharing_menu) {
        m_display_sharing_menu = new QMenu("Sharing", this);
        add_menu_action(*m_display_sharing_menu, "Stop sharing"sv, [this] { view().stop_sharing_display(); });
        m_location_edit->follow_in_use_menu(WebView::TabIndicator::SharingDisplay, *m_display_sharing_menu);
    }
    auto& chip = m_location_edit->in_use_chip(WebView::TabIndicator::SharingDisplay);
    auto x = m_window->toolbar().menu_offset_toward_page(*m_display_sharing_menu, chip.width());
    m_display_sharing_menu->popup(chip.mapToGlobal(QPoint { x, chip.height() }));
}

void Tab::show_zoom_popover(QAction& zoom_level)
{
    if (!m_zoom_popover) {
        auto* popover = new ZoomPopover(this, zoom_level);
        popover->on_zoom_in = [this] { view().zoom_in(); };
        popover->on_zoom_out = [this] { view().zoom_out(); };
        popover->on_reset = [this] {
            view().reset_zoom();
            m_zoom_popover->close();
        };
        m_location_edit->follow_zoom_popover(*popover);
        m_zoom_popover = popover;
    }

    auto& popover = *m_zoom_popover;
    popover.setStyleSheet(ChromeStyle::zoom_popover_style_sheet(Theme::chrome_palette(*this)));
    popover.adjustSize();
    // The panel hangs from the address field, lined up with its right edge.
    move_popover_below(popover, *m_location_edit);
    popover.show();
    move_popover_below(popover, *m_location_edit);
}

void Tab::show_bookmark_popover()
{
    auto& store = Application::bookmark_store();
    auto just_added = BookmarkPopover::JustAdded::No;
    auto bookmark = store.find_bookmark_by_url(view().url());
    if (!bookmark.has_value()) {
        Optional<String> title;
        if (auto page_title = view().title().to_utf8(); !page_title.is_empty())
            title = AK::move(page_title);
        m_location_edit->animate_trailing_action_change(LocationEdit::TrailingActionMotion::Pop, [&] {
            Application::bookmarks().add_bookmark({
                .url = view().url(),
                .title = AK::move(title),
                .favicon_hash = view().favicon_hash(),
                .favicon_is_site_fallback = view().favicon_is_root(),
            });
        });
        bookmark = store.find_bookmark_by_url(view().url());
        just_added = BookmarkPopover::JustAdded::Yes;
    }
    if (!bookmark.has_value())
        return;

    if (!m_bookmark_popover) {
        m_bookmark_popover = new BookmarkPopover(this);
        m_bookmark_popover->on_remove = [this](Function<void()> const& remove) {
            m_location_edit->animate_trailing_action_change(LocationEdit::TrailingActionMotion::Fade, remove);
        };
        m_location_edit->follow_bookmark_popover(*m_bookmark_popover);
    }
    m_bookmark_popover->update_chrome_style(palette());
    m_bookmark_popover->set_bookmark(bookmark->id, just_added);
    auto& anchor = m_location_edit->trailing_action_button();
    move_popover_below(*m_bookmark_popover, anchor);
    m_bookmark_popover->show();
    move_popover_below(*m_bookmark_popover, anchor);
}

void Tab::close_popovers()
{
    for (auto* popover : { static_cast<QWidget*>(m_private_session_popover), static_cast<QWidget*>(m_site_settings_popover), static_cast<QWidget*>(m_zoom_popover), static_cast<QWidget*>(m_bookmark_popover) }) {
        if (popover)
            popover->close();
    }
}

// Settings are kept for websites, so a page that is not from one says why it has none.
static QString explanation_for_page_without_site(URL::URL const& url)
{
    if (url.scheme() == "about"sv)
        return QStringLiteral(BROWSER_NAME " pages have no site settings.");
    if (url.scheme() == "file"sv)
        return QStringLiteral("Files on this computer have no site settings.");
    // NB: A page from a website can still have no origin of its own to keep settings for, for example when its
    //     Content-Security-Policy sandboxes it.
    if (url.scheme().is_one_of("http"sv, "https"sv))
        return QStringLiteral("This page has no site settings.");
    return QStringLiteral("Pages that are not from a website have no site settings.");
}

void Tab::show_site_settings_popover()
{
    auto origin = view().permission_origin();

    if (!m_site_settings_popover) {
        m_site_settings_popover = new SiteSettingsPopover(this, Application::settings());
        m_location_edit->follow_site_settings_popover(*m_site_settings_popover);
        m_site_settings_popover->on_content_blocking_toggle = [this](bool enabled) {
            auto snapshot = view().content_blocking_snapshot();
            if (!snapshot.site.has_value() || !snapshot.can_toggle())
                return;
            if (Application::settings().set_content_blocker_enabled_for_site(*snapshot.site, enabled).is_error())
                return;
            view().reload();
        };
        m_site_settings_popover->on_open_all_site_settings = [this] {
            m_window->new_tab_from_url(URL::Parser::basic_parse("about:settings#permissions"sv).release_value(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
        };
        m_site_settings_popover->on_report_broken_site = [] {
            Application::the().report_website_issue_action()->trigger();
        };
        m_site_settings_popover->on_open_filter_lists = [this] {
            m_window->new_tab_from_url(URL::Parser::basic_parse("about:settings#blocking"sv).release_value(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
        };
        // A change reaches every page of the site at once, and the panel shows it right away. It applies to the site
        // the panel was opened for, as the tab may move on to another while a menu of the panel is open.
        m_site_settings_popover->on_permission_change = [this](Web::Permissions::PermissionName name, Optional<WebView::PermissionDecision> decision) {
            view().set_site_permission(*m_site_settings_popover_origin, name, decision);
            refresh_site_settings_popover();
        };
        m_site_settings_popover->on_reset_permissions = [this] {
            view().reset_site_permissions(*m_site_settings_popover_origin);
            refresh_site_settings_popover();
        };
    }

    m_site_settings_popover->update_chrome_style(palette());
    if (origin.is_opaque()) {
        // NB: The popover no longer shows the site it was last opened for.
        m_site_settings_popover_origin = {};
        m_site_settings_popover->set_page_without_site(title(), explanation_for_page_without_site(url()), favicon_on_panel());
    } else {
        m_site_settings_popover_origin = origin;
        m_site_settings_popover->set_site({
            .origin = AK::move(origin),
            .host_for_settings = view().current_host_for_settings(),
            .is_private = view().is_private() == WebView::IsPrivate::Yes,
            .favicon = m_favicon,
            .content_blocking = view().content_blocking_snapshot(),
            .permissions = view().site_permission_rows(),
        });
    }
    move_popover_below(*m_site_settings_popover, site_settings_anchor(), m_window->toolbar().popover_alignment_toward_page());
    m_site_settings_popover->show();
    move_popover_below(*m_site_settings_popover, site_settings_anchor(), m_window->toolbar().popover_alignment_toward_page());
    m_site_settings_popover->raise();
}

// What the popovers about a site hang from: the site settings button, or the field before the button is first shown.
QWidget& Tab::site_settings_anchor() const
{
    auto& button = m_location_edit->site_settings_button();
    return button.isVisible() ? button : static_cast<QWidget&>(*m_location_edit);
}

// The rows are read again for the site the panel was opened for; a panel whose tab has moved on to another site closes
// instead, since its rows would be the new site's.
void Tab::refresh_site_settings_popover()
{
    if (!m_site_settings_popover || !m_site_settings_popover_origin.has_value())
        return;
    if (!view().permission_origin().is_same_origin(*m_site_settings_popover_origin)) {
        m_site_settings_popover->close();
        return;
    }
    m_site_settings_popover->set_permissions(view().site_permission_rows());
}

void Tab::show_private_session_popover()
{
    if (m_window->is_private() == WebView::IsPrivate::No)
        return;

    if (!m_private_session_popover) {
        m_private_session_popover = new MessagePopover(this, PRIVATE_SESSION_POPOVER_WIDTH, "Start a fresh private session?",
            "This closes all private windows and deletes history and other site data from the current private browsing session.",
            MessagePopover::Action { "Cancel", {} }, { "Start fresh session", [] { Application::the().restart_private_browsing_session(); } });
    }

    m_private_session_popover->update_chrome_style(palette());
    position_private_session_popover();
    m_private_session_popover->show();
    position_private_session_popover();
    m_private_session_popover->raise();
}

void Tab::position_private_session_popover()
{
    if (!m_private_session_popover)
        return;

    m_private_session_popover->adjustSize();

    move_popover_below(*m_private_session_popover, m_window->ladybird_button(), m_window->toolbar().popover_alignment_toward_page(), m_window->ladybird_button().tile_rect());
}

FindInPageWidget& Tab::ensure_find_in_page()
{
    if (!m_find_in_page) {
        m_find_in_page = new FindInPageWidget(this, m_view);
        m_view->add_floating_surface(*m_find_in_page, WebContentView::FloatingSurfaceStay::UntilDismissed);
        m_find_in_page->setVisible(false);
    }
    return *m_find_in_page;
}

void Tab::show_find_in_page()
{
    auto& find_in_page = ensure_find_in_page();
    find_in_page.setVisible(true);
    find_in_page.focus_search_field();
}

void Tab::find_previous()
{
    ensure_find_in_page().find_previous();
}

void Tab::find_next()
{
    ensure_find_in_page().find_next();
}

bool Tab::has_pending_close_request() const
{
    return is_loaded() && m_page_dialogs->has_pending_close_request();
}

void Tab::request_close(Function<void(Tab&, CloseDecision)> on_decision)
{
    // A retry can force an unresponsive page closed, but must not bypass a visible prompt or resume the batch.
    if (m_on_close_decision && m_page_dialogs->is_asking_user_to_leave())
        return;
    clear_close_decision_callback();

    m_window->cancel_window_close_preflight();

    // Ask the Hub directly so an unresponsive page cannot stall the batch.
    Function<void(bool)> on_preflight;
    if (on_decision) {
        on_preflight = [tab = QPointer { this }, generation = m_close_generation](bool approved) {
            if (!tab || generation != tab->m_close_generation || !tab->has_pending_close_request())
                return;
            if (approved) {
                tab->view().prepare_for_immediate_close();
                tab->view().on_close();
                return;
            }
            auto on_decision = AK::move(tab->m_on_close_decision);
            tab->m_page_dialogs->cancel_close_preflight();
            if (on_decision)
                on_decision(*tab, CloseDecision::Interrupted);
        };
    }
    if (is_loaded() && !m_page_dialogs->request_close(AK::move(on_preflight)))
        m_on_close_decision = AK::move(on_decision);
    else if (on_decision)
        on_decision(*this, CloseDecision::Approved);
    else
        m_window->definitely_close_tab(tab_index());
}

void Tab::request_window_close_preflight(Function<void(bool)> on_complete)
{
    if (!is_loaded()) {
        on_complete(true);
        return;
    }

    m_page_dialogs->request_close_preflight(AK::move(on_complete));
}

bool Tab::is_window_close_preflight_current() const
{
    return !is_loaded() || m_page_dialogs->is_close_preflight_current();
}

void Tab::cancel_window_close_preflight()
{
    // Dismissing a prompt on behalf of the window must not resume a tab close.
    clear_close_decision_callback();
    if (is_loaded())
        m_page_dialogs->cancel_close_preflight();
}

Function<void()> Tab::prepare_for_window_close()
{
    if (!is_loaded())
        return [] { };

    m_window_is_closing = true;
    m_on_close_decision = {};
    return m_page_dialogs->prepare_for_close();
}

}
