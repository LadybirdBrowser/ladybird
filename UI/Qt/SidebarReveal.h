/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>

#include <QDeadlineTimer>
#include <QObject>
#include <QPoint>

class QTimer;
class QWidget;

namespace Ladybird {

// A collapsed sidebar shows over the page while the pointer is where it would be, or while something in it has the keyboard
// focus. It can leave a strip of itself in the window for the pointer to go to, or else the window's edge takes its place.
// It stays until neither it nor anything that was opened from it is in use, or for as long as it is held there. This
// decides when the sidebar shows, and its owner moves it.
class SidebarReveal final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    enum class Animate : u8 {
        No,
        Yes,
    };

    enum class Side : u8 {
        Left,
        Right,
    };

    // The area is as wide as the window, and holds the sidebar at one of its sides.
    SidebarReveal(QWidget& area, QWidget& sidebar, Function<bool(QWidget const&)> is_in_sidebar);

    // The width is that of the strip that the sidebar leaves in the window while it is concealed.
    void set_concealed_sidebar(Side, int width);

    // The sidebar starts out concealed unless it is held. Neither enabling nor disabling this reports a change.
    void set_enabled(bool);
    bool is_enabled() const { return m_enabled; }
    bool is_revealed() const { return m_revealed; }
    void reveal(Animate);

    // While it is held, the sidebar shows whether it is in use or not.
    void set_held(bool);
    bool is_held() const { return m_held; }

    // Called when the user starts to move or resize the window by dragging it.
    void window_drag_started();

    Function<void(Animate)> on_change;

private:
    virtual bool eventFilter(QObject* watched, QEvent* event) override;

    bool event_is_for_this_window(QObject* watched) const;
    void pointer_moved(Optional<QPoint> global_position, bool button_is_down);
    Optional<QPoint> pointer_position() const;
    bool pointer_is_within(int width) const;
    int reveal_zone_width() const;
    bool pointer_can_reveal_sidebar() const;
    bool pointer_caught_leaving_sidebar() const;
    bool is_in_use() const;
    void update_conceal_timer();
    void conceal();

    QWidget& m_area;
    QWidget& m_sidebar;
    Function<bool(QWidget const&)> m_is_in_sidebar;
    QTimer* m_reveal_timer { nullptr };
    QTimer* m_use_poll_timer { nullptr };
    QTimer* m_conceal_timer { nullptr };
    Optional<QPoint> m_last_pointer_position;
    QDeadlineTimer m_window_drag_takes_pointer;
    Side m_side { Side::Left };
    int m_concealed_width { 0 };
    bool m_enabled { false };
    bool m_revealed { false };
    // Whether the sidebar last left because it was no longer in use, rather than because the user hid it.
    bool m_left_on_its_own { false };
    bool m_held { false };
};

}
