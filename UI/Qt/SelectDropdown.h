/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebCommon/HTML/SelectItem.h>
#include <LibWebCommon/HTML/SelectTypeAhead.h>

#include <QMenu>
#include <QRect>
#include <QTreeWidget>

namespace Ladybird {

// The popup menu for a <select> element. Every open() ends in exactly one on_closed() call — carrying the chosen item's
// id, or nothing when the menu went away without a choice — unless close_without_reporting() took the menu down. The
// call carries the ID of the request the menu last showed the items of.
class SelectDropdown final : public QMenu {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit SelectDropdown(QWidget* parent);

    void open(u64 request_id, QRect const& anchor, float item_font_size, Vector<Web::HTML::SelectItem> const&);
    // Also while the menu waits for the one before it to close.
    bool is_open() const { return isVisible() || m_pending_open.has_value(); }
    void close_without_reporting();

    Function<void(u64 request_id, Optional<u32> const& selected_item_id)> on_closed;

private:
    void keyPressEvent(QKeyEvent*) override;
    QPoint prepare_menu(QRect const& anchor, float item_font_size, Vector<Web::HTML::SelectItem> const&);
    void populate(int minimum_width, QSize maximum_size, float item_font_size, Vector<Web::HTML::SelectItem> const&);
    void retire_actions();

    struct PendingOpen {
        u64 request_id { 0 };
        QRect anchor;
        float item_font_size { 0 };
        Vector<Web::HTML::SelectItem> items;
    };

    u64 m_request_id { 0 };
    Web::HTML::SelectTypeAhead m_type_ahead;
    bool m_in_event_loop { false };
    Optional<PendingOpen> m_pending_open;
    bool m_suppress_close_report { false };
    Optional<u32> m_chosen_item_id;
    QList<QAction*> m_retired_actions;
};

class DataListPopup final : public QTreeWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DataListPopup(QWidget* parent);
    void open(u64 request_id, QRect const& input, Vector<Web::HTML::SelectItem> const&);
    void dismiss(Optional<u32> choice = {});
    void close_without_reporting();

    Function<void(u64, Optional<u32> const&)> on_closed;

private:
    bool eventFilter(QObject*, QEvent*) override;

    Optional<u64> m_request_id;
};

}
