/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/kmalloc.h>
#include <LibWebView/Settings.h>

#include <QWidget>

class QBoxLayout;

namespace Ladybird {

using DockSide = WebView::DevToolsSide;

// A panel beside the page. The user resizes it by the edge that it shares with the page.
class DockedPanel : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~DockedPanel() override;

    DockSide side() const { return m_side; }
    bool takes_width() const { return m_side != DockSide::Bottom; }

    // The layout gives the panel this much as long as the page keeps its minimum size.
    int panel_size() const;
    void set_panel_size(int);
    // Fits the panel to a changed maximum size, out of which it grows back to the size it was given.
    void update_panel_size();

    virtual QSize sizeHint() const override;

protected:
    struct Sizes {
        int minimum { 0 };
        int by_default { 0 };
    };

    DockedPanel(QWidget* parent, DockSide, Sizes width, Sizes height);

    void set_side(DockSide);
    // Takes all of the window that the panel has for itself, until the next set_side().
    void fill_window();

    QWidget& content() const { return *m_content; }
    QWidget& resize_handle() const { return *m_resize_handle; }

    virtual int maximum_panel_size() const { return QWIDGETSIZE_MAX; }
    virtual void user_did_resize_to(int) = 0;

    virtual bool eventFilter(QObject*, QEvent*) override;

private:
    Sizes const& sizes() const { return takes_width() ? m_width_limits : m_height_limits; }
    int position_along_resize(QPoint global_position) const;
    int clamped_size(int) const;
    void apply_size(int);

    DockSide m_side;
    Sizes m_width_limits;
    Sizes m_height_limits;
    QBoxLayout* m_layout { nullptr };
    QWidget* m_resize_handle { nullptr };
    QWidget* m_content { nullptr };
    int m_wanted_size { 0 };
    int m_applied_size { 0 };

    struct Drag {
        int start_position { 0 };
        int start_size { 0 };
    };
    Optional<Drag> m_drag;
};

}
