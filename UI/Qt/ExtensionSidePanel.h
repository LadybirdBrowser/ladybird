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
#include <UI/Qt/DockedPanel.h>

namespace Ladybird {

class BrowserWindow;
class PagePrompts;
class WebContentView;

class ExtensionSidePanel final : public DockedPanel {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr int default_width = 320;
    static constexpr int minimum_width = 200;

    ExtensionSidePanel(BrowserWindow&, Optional<u64> hub_view_id, String extension_id);
    virtual ~ExtensionSidePanel() override;

    BrowserWindow& browser_window() const { return m_window; }
    String const& extension_id() const { return m_extension_id; }

    WebContentView& view() { return *m_view; }
    void set_header(QString const& title, QIcon const& icon);
    void update_chrome_style();

private:
    virtual bool event(QEvent*) override;
    virtual int maximum_panel_size() const override;
    virtual void user_did_resize_to(int width) override;

    BrowserWindow& m_window;
    String m_extension_id;
    WebContentView* m_view { nullptr };
    OwnPtr<PagePrompts> m_page_prompts;
    QWidget* m_header { nullptr };
    QToolButton* m_icon { nullptr };
    QLabel* m_title { nullptr };
    QToolButton* m_close_button { nullptr };
};

}
