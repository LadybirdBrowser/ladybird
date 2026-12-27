/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>
#include <LibURL/URL.h>
#include <UI/Qt/HubWindow.h>

#include <QWidget>

class QLabel;

namespace Ladybird {

class ExclusiveAccessToast;
class PageDialogs;
class PagePrompts;
class RemoteView;
class WebContentView;
class WindowScreenObserver;

// The window of a page that an extension opened with windows.create() as a popup. It shows nothing but the page, which
// has controls of its own, such as the logger of a content blocker. To extensions, it is a window with one tab.
class ExtensionWindow final
    : public QWidget
    , public HubWindow {
public:
    AK_ALLOC_WITH_KMALLOC;

    ExtensionWindow(QString extension_name, URL::URL const&);
    virtual ~ExtensionWindow() override;

    // The window that shows the view, if it is one of an extension.
    static ExtensionWindow* find(RemoteView const&);

    WebContentView& view() const { return *m_view; }

    // The Hub hears of the window from now on, starting with how it is now.
    void start_reporting_to_hub();
    bool close_for_extension();

    // ^HubWindow
    virtual void request_window_close(Function<void(bool closed)> on_complete) override;
    virtual void request_close_preflight(Function<void(bool approved)> on_complete) override;
    virtual void cancel_window_close_preflight() override;
    virtual bool is_window_close_approved() const override { return m_close_approved && !m_is_deciding_on_downloads; }

private:
    virtual bool event(QEvent*) override;
    virtual void changeEvent(QEvent*) override;
    virtual void closeEvent(QCloseEvent*) override;
    virtual void moveEvent(QMoveEvent*) override;
    virtual void resizeEvent(QResizeEvent*) override;

    void connect_view();
    virtual void title_preface_changed() override;
    void update_title();
    void update_in_use_label();
    void report_to_hub();
    void update_pointer_lock_toast();
    void close_once_page_agrees(Function<void(bool)> on_complete);
    void ask_page_to_close();
    void finish_close_preflight(bool approved);

    QString m_extension_name;
    URL::URL m_initial_url;
    QLabel* m_site_label { nullptr };
    QLabel* m_in_use_label { nullptr };
    WebContentView* m_view { nullptr };
    PageDialogs* m_page_dialogs { nullptr };
    OwnPtr<PagePrompts> m_page_prompts;
    ExclusiveAccessToast* m_toast { nullptr };
    WindowScreenObserver* m_screen_observer { nullptr };
    // Set while the page is asked whether the window may close.
    Function<void(bool approved)> m_close_preflight_on_complete;
    u64 m_close_preflight_generation { 0 };
    bool m_has_shown_extension { false };
    bool m_reports_to_hub { false };
    bool m_is_closing { false };
    bool m_close_approved { false };
    // Set while a close waits for the user to let the active downloads stop.
    bool m_is_deciding_on_downloads { false };
    bool m_closing_for_extension { false };
    bool m_page_is_closed { false };
};

}
