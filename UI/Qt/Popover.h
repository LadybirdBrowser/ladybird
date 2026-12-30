/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>

#include <QCheckBox>
#include <QIcon>
#include <QPointer>
#include <QWidget>

class QFrame;
class QKeyEvent;
class QLabel;
class QPushButton;
class QScreen;
class QTimer;
class QCloseEvent;
class QHideEvent;
class QMoveEvent;
class QMouseEvent;
class QShowEvent;
class QVariantAnimation;
class QWheelEvent;

namespace Ladybird {

class PopoverArrow;

class Popover : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    QFrame& card() { return *m_card; }

    Function<void(bool)> on_visibility_change;

    // Moves the popover to where its card has its top left corner at the position.
    void move_card_to(QPoint global_position);

    // The point the popover hangs from, which it grows out of as it opens.
    void set_anchor_point(Optional<QPoint> point) { m_anchor_point = point; }

    void set_shows_arrow(bool shows_arrow) { m_shows_arrow = shows_arrow; }
    bool shows_arrow() const { return m_shows_arrow; }
    void point_arrow_at(QPoint global_tip, bool card_is_below_tip);

    void set_passes_scrolling_through(bool passes_scrolling_through) { m_passes_scrolling_through = passes_scrolling_through; }

    virtual void setVisible(bool) override;
    void close_immediately();
    // Closes the popover, as another window is about to be activated.
    void close_for_other_window();

protected:
    explicit Popover(QWidget* parent);

    void set_leaves_input_to_window(bool);
    void finish_fading_in();
    bool is_fading_out() const { return m_is_fading_out; }

    // The user did not close the popover, so one that waits for an answer can come back with its window.
    virtual void will_close_for_other_window() { }
    // The other window was not activated, and the window of the popover still is the active one.
    virtual void other_window_was_not_activated() { }

    virtual void showEvent(QShowEvent*) override;
    virtual void hideEvent(QHideEvent*) override;
    virtual void mousePressEvent(QMouseEvent*) override;
    virtual void wheelEvent(QWheelEvent*) override;
    virtual void moveEvent(QMoveEvent*) override;
#if !defined(AK_OS_MACOS)
    virtual void closeEvent(QCloseEvent*) override;
    virtual void paintEvent(QPaintEvent*) override;
#endif

private:
    void place_arrow();
#if defined(AK_OS_LINUX)
    void keep_card_in_place_on_wayland();
#endif

    QFrame* m_card { nullptr };
    Optional<QPoint> m_anchor_point;
    bool m_shows_arrow { false };
    bool m_passes_scrolling_through { false };
    bool m_is_fading_out { false };
    PopoverArrow* m_arrow { nullptr };
    bool m_arrow_reaches_tip { false };
    bool m_card_is_below_arrow_tip { false };
#if defined(AK_OS_MACOS)
    QPointer<QWidget> m_opening_snapshot;
    Optional<QPixmap> m_closing_picture;
    bool m_is_closing_immediately { false };
#else
    enum class AfterFadingOut {
        Hide,
        Close,
    };
    void fade_in(Optional<QPointF> origin);
    void fade_out(AfterFadingOut);
    void show_fading_picture();
    void stop_fading();
    QPointer<QVariantAnimation> m_fading_animation;
    Optional<QPixmap> m_fading_picture;
    Optional<QPointF> m_fading_origin;
    qreal m_fading_progress { 1 };
    bool m_is_finishing_close { false };
#endif
};

// Closes the popups that are open, or that still fade out, other than those of the window. This is for a window that is
// about to be activated.
void close_popups_of_other_windows(QWidget const& window);

class MessagePopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    struct Action {
        QString label;
        Function<void()> on_click;
    };

    MessagePopover(QWidget* parent, int width, QString const& title, QString const& body, Optional<Action> dismiss, Action accept, QIcon const& icon = {}, Optional<Action> link = {});

    void set_icon(QIcon const&);
    void update_chrome_style(QPalette const&);

private:
    void show_body();

    QString m_body;
    QString m_link_label;
    QLabel* m_icon_label { nullptr };
    QLabel* m_body_label { nullptr };
};

class PastePopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit PastePopover(QWidget* parent);

    void update_chrome_style(QPalette const&);
    void ask(Function<void(bool)> on_answer);

private:
    virtual void hideEvent(QHideEvent*) override;
    virtual void keyPressEvent(QKeyEvent*) override;

    void answer(bool accepted);

    QPushButton* m_paste_button { nullptr };
    QTimer* m_enable_timer { nullptr };
    Function<void(bool)> m_on_answer;
};

// A small switch in the style of the system's, for settings in popovers.
class PopoverSwitch final : public QCheckBox {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit PopoverSwitch(QWidget* parent);

    virtual QSize sizeHint() const override { return { 36, 22 }; }

private:
    virtual bool hitButton(QPoint const& position) const override { return rect().contains(position); }
    virtual void paintEvent(QPaintEvent*) override;
    virtual void focusInEvent(QFocusEvent*) override;

    bool m_has_keyboard_focus { false };
};

// A checkbox: a rounded box, ringed when unchecked, filled with a white check when checked.
class PopoverCheckBox final : public QCheckBox {
public:
    AK_ALLOC_WITH_KMALLOC;

    PopoverCheckBox(QString const& text, QWidget* parent);

    virtual QSize sizeHint() const override;

private:
    virtual bool hitButton(QPoint const& position) const override { return rect().contains(position); }
    virtual void paintEvent(QPaintEvent*) override;
    virtual void focusInEvent(QFocusEvent*) override;

    bool m_has_keyboard_focus { false };
};

// Shows a hidden sidebar at once if the anchor is in it, so that what opens from the anchor opens in the window.
void bring_anchor_into_view(QWidget const& anchor);

// Which edges of the popover's card and its anchor line up.
enum class PopoverAlignment : u8 {
    Leading,
    Trailing,
};
// The popover hangs from the anchor's rect, or from the given part of it where the anchor draws less than all of it.
void move_popover_below(Popover&, QWidget& anchor, PopoverAlignment = PopoverAlignment::Trailing, Optional<QRect> anchor_rect = {});
// The popover stands on the anchor, for an anchor near the bottom of the window.
void move_popover_above(Popover&, QWidget& anchor, PopoverAlignment = PopoverAlignment::Leading, Optional<QRect> anchor_rect = {});
int room_for_popover_below(Popover const&, QWidget const& anchor);
int room_for_popover_above(Popover const&, QWidget const& anchor);
// The screen that a popover below or above the anchor is kept on, if any.
QScreen* screen_for_popover_below(QWidget const& anchor, Optional<QRect> anchor_rect = {});
QScreen* screen_for_popover_above(QWidget const& anchor, Optional<QRect> anchor_rect = {});
void cast_popover_shadow(QWidget&, qreal blur_radius = 36, qreal offset = 14);

// A surface that is a native view of its own, floating over the page, cannot draw a shadow outside itself. This gives it
// the popovers' shadow, cast by a native view behind it that follows it around and lets the mouse through.
enum class FloatingShadowTone : u8 {
    FollowTheme,
    // For surfaces that are dark in both themes.
    Dark,
};
enum class FloatingShadowKind : u8 {
    Popover,
    // A sheet hangs from the top of the page, and casts the deeper shadow of a dialog below it only.
    Sheet,
    // A focused field that grows into a popover keeps its focus ring around the whole surface.
    FocusedField,
};
QWidget& cast_floating_shadow(QWidget& surface, qreal corner_radius, FloatingShadowTone = FloatingShadowTone::FollowTheme, FloatingShadowKind = FloatingShadowKind::Popover);

// Floating surfaces and their shadows are native views embedded in the browser window on macOS, which have no window
// opacity of their own.
void set_floating_window_opacity(QWidget&, qreal opacity);

}
