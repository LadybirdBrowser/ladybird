/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Platform.h>
#include <AK/kmalloc.h>
#include <LibURL/URL.h>
#include <LibWebView/HistoryStore.h>

#include <QPointer>
#include <QWidgetAction>

#include <functional>

class QAction;
class QActionGroup;
class QMenu;
class QPoint;
class QPushButton;
class QWidget;

namespace Ladybird {

class PlaybackSpeedRowWidget;
class WebContentView;

QAction* create_action(QObject& parent, StringView text, Function<void()> = {});
QAction* add_menu_action(QMenu&, StringView text, Function<void()> = {});
QAction* add_checkable_menu_action(QMenu&, StringView text, Function<void(bool)>, QActionGroup* = nullptr);
void set_shortcut_hint(QAction&, QAction const& shortcut_owner);

void add_history_navigation_actions(QMenu&, QAction& back, QAction& forward, QAction& home);
void update_history_menu(QMenu& menu, WebContentView*);

using HistoryMenuNavigator = std::function<void(URL::URL const&)>;
// Puts `entries` in the History menu after Back and Forward, with `navigate` called for the one the user picks, unless
// the menu already shows the same entries for the same `context`.
void update_history_menu(QMenu& menu, QObject* context, Vector<WebView::HistoryEntry> const& entries, HistoryMenuNavigator navigate);
void populate_session_history_traversal_menu(QMenu& menu, WebContentView&, int direction);

#if defined(AK_OS_MACOS)
// Makes the menu AppKit's Windows menu whenever the window is focused, so AppKit adds its window commands to it.
void register_windows_menu(QMenu&, QWidget& window);
#endif

class MenuZoomRow final : public QWidgetAction {
public:
    AK_ALLOC_WITH_KMALLOC;

    MenuZoomRow(QMenu&, QAction& zoom_out, QAction& reset_zoom, QAction& zoom_in, QAction& zoom_level);

    void update_style();

private:
    QPushButton* m_zoom_out { nullptr };
    QPushButton* m_zoom_in { nullptr };
};

static constexpr double MINIMUM_PLAYBACK_SPEED = 0.25;
static constexpr double MAXIMUM_PLAYBACK_SPEED = 4.0;
static constexpr double NORMAL_PLAYBACK_SPEED = 1.0;
static constexpr double PLAYBACK_SPEED_DRAG_STEP = 0.05;
static constexpr double PLAYBACK_SPEED_KEY_STEP = 0.25;
static constexpr int PLAYBACK_SPEED_SNAP_DISTANCE = 6;

QString format_playback_speed(double);
double playback_speed_after_key_step(double playback_speed, int direction);

#if defined(AK_OS_MACOS)
// AppKit shows the menu, so the action's item gets a native slider in place of the widget Qt would put there.
void use_native_playback_speed_view(QMenu&, QAction&, double playback_speed, Function<void(double)> on_change);
#endif

// A row whose slider sets a playback speed. Left and Right step the speed while the row is the menu's active item.
class MenuPlaybackSpeedRow final : public QWidgetAction {
public:
    AK_ALLOC_WITH_KMALLOC;

    MenuPlaybackSpeedRow(QMenu&, double playback_speed, Function<void(double)> on_change);

private:
    virtual bool eventFilter(QObject*, QEvent*) override;

    QMenu& m_menu;
    PlaybackSpeedRowWidget* m_row { nullptr };
    Function<void(double)> m_on_change;
};

// The property of a QAction whose button pulses while its work is in progress.
static constexpr auto BUSY_ACTION_PROPERTY = "LadybirdBusyAction";

// A toolbar action that follows the selected tab's command while keeping its own icon.
class ActionBinding {
    AK_MAKE_NONCOPYABLE(ActionBinding);

public:
    explicit ActionBinding(QWidget& parent);
    ~ActionBinding();

    QAction& action() const { return *m_action; }
    void bind(QAction*);

private:
    void update();

    QAction* m_action { nullptr };
    QPointer<QAction> m_source;
    QMetaObject::Connection m_changed_connection;
    QMetaObject::Connection m_destroyed_connection;
};

#if defined(AK_OS_MACOS)
void enable_menu_icons(QMenu&);
#endif

void execute_context_menu(QMenu&, QPoint const& global_position);
void dismiss_context_menu(QMenu&);
void dismiss_menu_on_tab_selection_change(QMenu&);
void delete_menu_later(QMenu&);
QMenu& replace_context_menu(QPointer<QMenu>& shown_menu, QMenu&);
void execute_context_menu_later(QPointer<QMenu>& shown_menu, QMenu&, QPoint const& global_position);

}
