/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/kmalloc.h>

#include <QIcon>
#include <QLabel>
#include <QToolButton>
#include <QWidget>

namespace Ladybird {

class BrowserWindow;
class PagePrompts;
class WebContentView;

class ExtensionSidePanel final : public QWidget {
    AK_ALLOC_WITH_KMALLOC;

public:
    static constexpr int default_width = 320;
    static constexpr int minimum_width = 200;

    ExtensionSidePanel(BrowserWindow&, Optional<u64> hub_view_id, String extension_id);
    virtual ~ExtensionSidePanel() override;

    BrowserWindow& browser_window() const { return m_window; }
    String const& extension_id() const { return m_extension_id; }

    WebContentView& view() { return *m_view; }
    void set_header(QString const& title, QIcon const& icon);
    void set_panel_width(int);
    void update_width() { apply_width(m_width); }
    void update_chrome_style();

private:
    virtual bool event(QEvent*) override;
    virtual bool eventFilter(QObject*, QEvent*) override;

    void apply_width(int);

    BrowserWindow& m_window;
    String m_extension_id;
    WebContentView* m_view { nullptr };
    OwnPtr<PagePrompts> m_page_prompts;
    QWidget* m_header { nullptr };
    QWidget* m_resize_handle { nullptr };
    QToolButton* m_icon { nullptr };
    QLabel* m_title { nullptr };
    QToolButton* m_close_button { nullptr };
    int m_width { default_width };
    Optional<int> m_drag_start_x;
    int m_drag_start_width { 0 };
};

}
