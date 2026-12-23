/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashTable.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibGfx/Size.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Popover.h>

class QIcon;
class QLabel;
class QMoveEvent;

namespace Ladybird {

class RemoteView;
class WebContentView;
class WindowScreenObserver;

// The mouse buttons and keys that are pressed, as far as one side of the popover's input gate has seen them.
struct PressedInputs {
    void note(QEvent const&);
    bool is_release_of_press(QEvent const&) const;

    Qt::MouseButtons mouse_buttons;
    HashTable<int> keys;
};

// The toolbar buttons of the extensions that are loaded, as the Hub last told them.
Vector<Hub::ExtensionAction> const& extension_actions();
void set_extension_actions(Vector<Hub::ExtensionAction>, bool has_loaded_extensions);
// Whether any extension is loaded, with a toolbar button or not.
bool has_loaded_extensions();
// What the toolbar button of an extension shows for the tab, or for any tab without a state of its own.
Hub::ExtensionActionState const& extension_action_state(Hub::ExtensionAction const&, Optional<u64> tab_id);
// The icon of the toolbar button of an extension on a surface of the given color, or a null icon if it has none.
QIcon icon_of_extension_action(Hub::ExtensionActionState const&, QColor const& surface);
// The icon, of the size, with the badge of the state over it, if it has one.
QIcon icon_with_extension_badge(QIcon const&, Hub::ExtensionActionState const&, int size, QPalette const&);

// The popup of an extension: a card that hangs from the extensions button, and shows the extension's page. Its header
// names the extension, as the Hub knows it, so that the page cannot pass as part of the browser.
class ExtensionPopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    ExtensionPopover(QWidget* parent, RemoteView const& owner_view, u64 view_id, QString const& extension_name);
    virtual ~ExtensionPopover() override;

    static ExtensionPopover* find(u64 view_id);

    u64 view_id() const { return m_view_id; }
    u64 owner_view_id() const { return m_owner_view_id; }

    void set_page_size(Gfx::IntSize);
    void show_when_ready();
    void update_chrome_style(QPalette const&);

    // The popover is open from when it is made, though it is shown only once its page is ready to be seen.
    bool is_open() const { return !m_is_dismissed && !is_fading_out(); }
    void dismiss();

    Function<void()> on_ready_to_show;
    // The button that the popover hangs from, a click on which closes it.
    Function<QWidget const&()> button;

    // The popover moves to stay at its button as its size changes.
    Function<void()> on_size_change;
    // The most room that the card may take, as its button leaves it on the screen.
    Function<QSize()> room_for_card;

private:
    virtual bool eventFilter(QObject*, QEvent*) override;
    virtual void showEvent(QShowEvent*) override;
    virtual void hideEvent(QHideEvent*) override;
    virtual void moveEvent(QMoveEvent*) override;

    void update_size();
    void block_input_for_a_moment();
    bool should_block_input(QEvent&);
    void set_window_type(Qt::WindowType);
    void fit_title(int width);
    void show_if_still_open();
    void tell_hub_it_is_dismissed();

    u64 m_view_id { 0 };
    u64 m_owner_view_id { 0 };
    WebContentView* m_view { nullptr };
    WindowScreenObserver* m_screen_observer { nullptr };
    QLabel* m_title_label { nullptr };
    QString m_extension_name;
    MonotonicTime m_takes_input_at { MonotonicTime::now() };
    bool m_is_moving_as_page_resizes { false };
    bool m_is_changing_window_type { false };
    size_t m_open_dialogs { 0 };
    QRect m_popup_geometry;
    Gfx::IntSize m_page_size;
    QSize m_dialog_size;
    PressedInputs m_delivered_presses;
    PressedInputs m_held_back_presses;
    bool m_did_show { false };
    bool m_waiting_for_frame { false };
    bool m_is_dismissed { false };
};

}
