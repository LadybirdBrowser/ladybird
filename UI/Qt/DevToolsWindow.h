/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/kmalloc.h>

#include <QPoint>
#include <QWidget>

namespace Ladybird {

class DevToolsPane;
class Tab;
class WebContentView;
class WindowScreenObserver;

// The window of the developer tools of one tab, while they are not docked beside its page. It shows the pane that the tab
// owns, and goes away once the pane leaves it.
class DevToolsWindow final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    DevToolsWindow(DevToolsPane&, Tab&);
    virtual ~DevToolsWindow() override;

    // The window that the user is in, if it is one of developer tools.
    static DevToolsWindow* active();

    Tab& tab() const;

    void show_pane();
    void release_pane();
    void update_view(WebContentView&) const;
    void update_chrome_style();

private:
    virtual bool event(QEvent*) override;
    virtual void closeEvent(QCloseEvent*) override;
    virtual void moveEvent(QMoveEvent*) override;
    virtual void resizeEvent(QResizeEvent*) override;

    void place();
    void save_geometry() const;
    void update_title(QString const& page_title);
    void update_view_of_pane() const;

    // None once the pane has left.
    DevToolsPane* m_pane { nullptr };
    WindowScreenObserver* m_screen_observer { nullptr };
    // From the corner of the frame to that of what is in it. There is no frame in full screen.
    QPoint m_size_of_frame_at_top_left;
    bool m_opens_maximized { false };
    bool m_was_shown { false };
};

}
