/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ElidedLabel.h>
#include <UI/Qt/ExtensionWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/PagePrompts.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WindowScreenObserver.h>

#include <QApplication>
#include <QCloseEvent>
#include <QIcon>
#include <QLabel>
#include <QPointer>
#include <QTimer>
#include <QVBoxLayout>

namespace Ladybird {

ExtensionWindow::ExtensionWindow(QString extension_name, URL::URL const& url)
    : HubWindow(static_cast<QWidget&>(*this))
    , m_extension_name(AK::move(extension_name))
    , m_initial_url(url)
{
    setWindowIcon(QIcon(":/Icons/ladybird.png"));

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);

    // The end of a host tells whose it is, so a long one loses its start.
    m_site_label = new ElidedLabel({}, Qt::ElideLeft, this);
    m_site_label->setAlignment(Qt::AlignCenter);
    m_site_label->hide();
    layout->addWidget(m_site_label);

    // The label wraps, so that a narrow window still tells all of what the page uses.
    m_in_use_label = new QLabel(this);
    m_in_use_label->setWordWrap(true);
    m_in_use_label->setAlignment(Qt::AlignCenter);
    m_in_use_label->hide();
    layout->addWidget(m_in_use_label);

    m_screen_observer = new WindowScreenObserver(*this);
    auto view_initial_state = WebContentViewInitialState {
        .is_private = WebView::IsPrivate::No,
        .maximum_frames_per_second = m_screen_observer->refresh_rate(),
        .display_id = m_screen_observer->display_id(),
        .high_dynamic_range_headroom = m_screen_observer->high_dynamic_range_headroom(),
        .owner_view_id = {},
        .id_of_page_host_in_hub = {},
        .is_tab = true,
    };
    // Making the view creates this window's native window on macOS, and when that lands on another screen than the
    // primary one, Qt delivers the move, resize, and screen change before m_view is set. So the view learns them here.
    m_view = new WebContentView(this, {}, view_initial_state);
    m_view->set_window_position({ x(), y() });
    m_view->set_window_size({ width(), height() });
    m_view->set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
    m_view->set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
    m_view->show_in_page_host_of_its_own();
    m_view->set_current_tab_of_window(true);
    m_screen_observer->on_device_pixel_ratio_change = [this] {
        m_view->set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
    };
    m_screen_observer->on_display_metadata_change = [this] {
        m_view->set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
    };
    layout->addWidget(m_view, 1);
    m_view->setFocus();

    m_page_dialogs = new PageDialogs(*m_view);
    m_page_dialogs->on_before_unload_prompt = [this] { bring_to_front(); };
    m_page_dialogs->on_before_unload_refused = [this] {
        if (m_close_preflight_on_complete)
            finish_close_preflight(false);
    };
    m_page_prompts = make<PagePrompts>(*this, *m_view, [this](Popover& popover) {
        move_popover_below(popover, *m_view, PopoverAlignment::Leading, QRect { 0, 0, m_view->width(), 0 });
    });

    // The toast only shows while the pointer is locked, when there is no cursor to click it with.
    m_toast = new ExclusiveAccessToast(this);
    m_toast->setAttribute(Qt::WA_TransparentForMouseEvents);
    m_view->add_floating_surface(*m_toast);

    connect_view();
    update_title();
    Application::the().add_extension_window_actions(*this);
}

ExtensionWindow::~ExtensionWindow()
{
    // A window that goes away without a close event tells the Hub that it closes too, before its view does.
    m_is_closing = true;
    report_to_hub();

    // A window that goes away while a caller waits on its close check stands in the way of no close.
    if (auto on_complete = AK::move(m_close_preflight_on_complete)) {
        Core::deferred_invoke([on_complete = AK::move(on_complete)] {
            on_complete(true);
        });
    }
}

ExtensionWindow* ExtensionWindow::find(RemoteView const& view)
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<ExtensionWindow>(widget); window && window->m_view == &view)
            return window;
    }
    return nullptr;
}

void ExtensionWindow::connect_view()
{
    m_view->on_title_change = [this](auto const&) {
        update_title();
    };
    // The window has no address field, so once its page leaves the extension, it names the site that it shows. Only the
    // about:blank that the window starts out with is none, as a site can write into a later one.
    m_view->on_url_change = [this](URL::URL const& url) {
        auto origin = url.origin();
        auto shows_extension = origin.is_same_origin(m_initial_url.origin());
        if (shows_extension)
            m_has_shown_extension = true;
        m_site_label->setText(origin.is_opaque() ? qformatted("{}:", url.scheme()) : qstring_from_ak_string(origin.serialize()));
        m_site_label->setVisible(!shows_extension && (m_has_shown_extension || url != URL::about_blank()));
    };
    m_view->on_tab_indicator_change = [this](auto, auto) {
        update_in_use_label();
    };
    // What the page shares can change while it goes on sharing.
    m_view->on_state_change = [this](auto const&) {
        update_in_use_label();
    };
    m_view->on_top_level_navigation_commit = [this](bool) {
        m_page_dialogs->did_commit_navigation();
        // The answer of a page whether the window may close does not hold for the next one.
        if (m_close_preflight_on_complete)
            ask_page_to_close();
        else
            cancel_window_close_preflight();
    };
    m_view->on_web_content_crashed = [this](auto) {
        m_page_dialogs->did_crash();
        m_page_prompts->did_crash();
        cancel_window_close_preflight();
    };

    m_view->on_activate_tab_and_window = [this] {
        bring_to_front();
    };
    m_view->on_close = [this] {
        m_page_is_closed = true;
        close();
    };
    m_view->on_restore_window = [this] {
        showNormal();
    };
    m_view->on_reposition_window = [this](auto const& position) {
        QWidget::move(position.x(), position.y());
    };
    m_view->on_resize_window = [this](auto const& size) {
        resize(size.width(), size.height());
    };
    m_view->on_maximize_window = [this] {
        showMaximized();
    };
    m_view->on_minimize_window = [this] {
        showMinimized();
    };
    // Nothing in the window would tell the user how to leave the full screen of a page.
    m_view->on_fullscreen_window = [this] {
        m_view->deny_fullscreen_window();
    };

    m_view->on_pointer_lock_notice = [this] {
        update_pointer_lock_toast();
    };

    // What the page opens goes to a browser window, which comes to the front if the page opened it to be seen.
    m_view->on_open_new_view = [this](auto activate_tab, Web::HTML::WebViewHints const& hints, u64 view_id) {
        if (hints.popup) {
            BrowserWindow::open_popup_window(hints, WebView::IsPrivate::No, view_id, *screen());
            return;
        }
        Application::the().open_view_in_new_tab(view_id, m_view->view_id(), WebView::IsPrivate::No, activate_tab);
        if (auto* view = RemoteView::find(view_id); view && view->on_activate_tab_and_window && activate_tab == Web::HTML::ActivateTab::Yes)
            view->on_activate_tab_and_window();
    };
}

void ExtensionWindow::title_preface_changed()
{
    update_title();
    report_to_hub();
}

// The title names the extension as the Hub knows it, so that its page cannot pass as part of the browser.
void ExtensionWindow::update_title()
{
    auto title = qstring_from_utf16_string(m_view->title());
    auto window_title = title.isEmpty() ? m_extension_name : QStringLiteral("%1 - %2").arg(title, m_extension_name);
    setWindowTitle(qstring_from_ak_string(title_preface()) + window_title);
}

// The window has no tab or address field that would tell what the page uses.
void ExtensionWindow::update_in_use_label()
{
    QStringList in_use;
    if (m_view->tab_indicator_visible(WebView::TabIndicator::UsingLocation))
        in_use.append("Using your location");
    for (auto device : WebView::CAPTURE_DEVICES) {
        if (!m_view->tab_indicator_visible(WebView::tab_indicator_of(device)))
            continue;
        switch (device) {
        case WebView::CaptureDevice::Microphone:
            in_use.append("Using your microphone");
            break;
        case WebView::CaptureDevice::Camera:
            in_use.append("Using your camera");
            break;
        }
    }
    if (m_view->tab_indicator_visible(WebView::TabIndicator::SharingDisplay))
        in_use.append(m_view->display_sharing_text());
    m_in_use_label->setText(in_use.join(QStringLiteral(" \u00B7 ")));
    m_in_use_label->setVisible(!in_use.isEmpty());
}

// The extension goes by its name here too, as its host is an identifier that the user does not know.
void ExtensionWindow::update_pointer_lock_toast()
{
    auto host = m_view->pointer_lock_host();
    if (!host.has_value()) {
        m_toast->hide();
        return;
    }
    auto is_extension = *host == qstring_from_ak_string(m_initial_url.serialized_host());
    m_toast->set_notice(is_extension ? m_extension_name : *host, ExclusiveAccessToast::Notice::PointerLock);
    m_toast->animate_show(m_view);
}

void ExtensionWindow::start_reporting_to_hub()
{
    m_reports_to_hub = true;
    report_to_hub();
}

void ExtensionWindow::report_to_hub()
{
    auto* hub = HubConnection::the_if_connected();
    if (!m_reports_to_hub || !hub)
        return;
    auto report = report_without_tabs();
    report.is_popup = true;
    report.is_closing = m_is_closing;
    report.view_ids.append(m_view->view_id());
    report.current_index = 0;
    // A window that closes says nothing after that.
    m_reports_to_hub = !m_is_closing;
    hub->async_window_did_report(report);
}

void ExtensionWindow::request_window_close(Function<void(bool)> on_complete)
{
    if (m_is_closing || m_close_approved || m_is_deciding_on_downloads || m_close_preflight_on_complete) {
        on_complete(false);
        return;
    }
    close_once_page_agrees(AK::move(on_complete));
}

void ExtensionWindow::close_once_page_agrees(Function<void(bool)> on_complete)
{
    request_close_preflight([weak_this = QPointer { this }, on_complete = AK::move(on_complete)](bool approved) mutable {
        // A close that did not wait for the page may be asking about the downloads already.
        if (!approved || !weak_this || weak_this->m_is_deciding_on_downloads) {
            on_complete(approved && !weak_this);
            return;
        }
        weak_this->m_is_deciding_on_downloads = true;
        // An extension waiting for the result needs an answer even if the window goes away before the next turn.
        QTimer::singleShot(0, qApp, [weak_this, on_complete = AK::move(on_complete)]() mutable {
            if (!weak_this || !weak_this->m_is_deciding_on_downloads) {
                on_complete(!weak_this);
                return;
            }
            if (!weak_this->m_close_approved) {
                weak_this->close_once_page_agrees(AK::move(on_complete));
                return;
            }

            auto stop_downloads = weak_this->prepare_to_stop_downloads_on_close();
            // The question about the downloads runs an event loop of its own, in which the window can go away.
            if (!weak_this || !weak_this->m_is_deciding_on_downloads) {
                on_complete(!weak_this);
                return;
            }
            weak_this->m_is_deciding_on_downloads = false;
            if (!stop_downloads) {
                weak_this->cancel_window_close_preflight();
                on_complete(false);
                return;
            }
            // While a replacement page decides whether to leave, another window can close or a new download can
            // start. Check the windows and ask about the downloads afresh once the new page agrees.
            if (!weak_this->is_window_close_approved()) {
                weak_this->close_once_page_agrees(AK::move(on_complete));
                return;
            }
            stop_downloads();
            on_complete(weak_this->close_after_checks());
        });
    });
}

bool ExtensionWindow::is_window_close_approved() const
{
    return m_close_approved && !m_is_deciding_on_downloads && (m_page_is_closed || m_page_dialogs->is_close_preflight_current());
}

void ExtensionWindow::request_close_preflight(Function<void(bool approved)> on_complete)
{
    // Whoever asks for the check closes the window, and has to ask about the downloads.
    m_is_deciding_on_downloads = false;
    // A page that closed itself has nothing left to ask.
    if (m_page_is_closed)
        m_close_approved = true;
    if (is_window_close_approved()) {
        on_complete(true);
        return;
    }
    // A check that already runs gives way to that of the caller.
    cancel_window_close_preflight();
    m_close_preflight_on_complete = AK::move(on_complete);
    ask_page_to_close();
}

void ExtensionWindow::ask_page_to_close()
{
    auto generation = ++m_close_preflight_generation;
    m_page_dialogs->request_close_preflight([weak_this = QPointer { this }, generation](bool approved) {
        if (!weak_this || weak_this->m_close_preflight_generation != generation)
            return;
        // A refusal of the user has ended the check before this, so any other is of a page that went away while it was
        // asked, and the page that took its place is asked instead.
        if (approved)
            weak_this->finish_close_preflight(true);
        else
            weak_this->ask_page_to_close();
    });
}

void ExtensionWindow::finish_close_preflight(bool approved)
{
    // An answer that is still on its way is for a check that is over.
    ++m_close_preflight_generation;
    auto on_complete = AK::move(m_close_preflight_on_complete);
    m_close_approved = approved;
    if (!approved)
        m_page_dialogs->cancel_close_preflight();
    on_complete(approved);
}

void ExtensionWindow::cancel_window_close_preflight()
{
    if (m_close_preflight_on_complete) {
        finish_close_preflight(false);
    } else if (m_close_approved) {
        m_close_approved = false;
        m_page_dialogs->cancel_close_preflight();
    }
}

bool ExtensionWindow::event(QEvent* event)
{
    if (event->type() == QEvent::WindowActivate || event->type() == QEvent::WindowDeactivate) {
        m_page_prompts->host_visibility_changed();
        report_to_hub();
    }
    if (event->type() == QEvent::PaletteChange)
        m_page_prompts->update_chrome_style();
    return QWidget::event(event);
}

void ExtensionWindow::changeEvent(QEvent* event)
{
    if (event->type() == QEvent::WindowStateChange)
        report_to_hub();
    QWidget::changeEvent(event);
}

void ExtensionWindow::moveEvent(QMoveEvent* event)
{
    QWidget::moveEvent(event);
    if (m_view)
        m_view->set_window_position({ x(), y() });
    report_to_hub();
}

void ExtensionWindow::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    if (m_view)
        m_view->set_window_size({ width(), height() });
    report_to_hub();
}

bool ExtensionWindow::close_for_extension()
{
    if (m_is_closing || m_close_approved || m_is_deciding_on_downloads || m_close_preflight_on_complete)
        return false;
    QPointer weak_this { this };
    m_closing_for_extension = true;
    auto closed = close();
    if (weak_this)
        m_closing_for_extension = false;
    return closed;
}

void ExtensionWindow::closeEvent(QCloseEvent* event)
{
    // The close that is under way goes on once it is known whether the downloads may stop.
    if (m_is_deciding_on_downloads || (m_close_approved && !is_closing_after_checks())) {
        event->ignore();
        return;
    }

    // A page that has neither answered nor asked the user by the next close may not be responding, so that close does
    // not wait for it.
    auto is_asking_page = static_cast<bool>(m_close_preflight_on_complete);
    auto page_is_unresponsive = is_asking_page && !m_page_dialogs->is_asking_user_to_leave();

    if (m_close_approved) {
        if (!m_page_is_closed)
            m_page_dialogs->prepare_for_close()();
    } else if (m_page_is_closed || m_closing_for_extension || page_is_unresponsive) {
        QPointer weak_this { this };
        m_is_deciding_on_downloads = true;
        auto stop_downloads = prepare_to_stop_downloads_on_close();
        // The question about the downloads runs an event loop of its own, in which the window can go away.
        if (!weak_this)
            return;
        m_is_deciding_on_downloads = false;
        if (!stop_downloads || (m_closing_for_extension && !m_view->confirm_extension_close())) {
            // The page may still answer, which must not close the window or ask about the downloads again.
            cancel_window_close_preflight();
            event->ignore();
            return;
        }
        stop_downloads();
    } else {
        event->ignore();
        if (!is_asking_page)
            request_window_close([](bool) { });
        return;
    }

    // The Hub hears that the window closes before its view does, so that it tells extensions why the tab closed.
    m_is_closing = true;
    report_to_hub();
    deleteLater();
    QWidget::closeEvent(event);
}

}
