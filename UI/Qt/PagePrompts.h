/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/kmalloc.h>
#include <UI/Qt/DisplaySourcePicker.h>
#include <UI/Qt/PasskeyPopover.h>
#include <UI/Qt/PermissionPromptPopover.h>

#include <QPointer>

class QWidget;

namespace Ladybird {

class Popover;
class WebContentView;

// The prompts of the browser for a page, in whichever widget shows it: whether the page may use a permission, the steps
// of a passkey ceremony, and which screen or window to share with it.
class PagePrompts {
    AK_MAKE_NONCOPYABLE(PagePrompts);
    AK_MAKE_NONMOVABLE(PagePrompts);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The host shows the page. It owns the popovers, so it has to outlive this.
    PagePrompts(QWidget& host, WebContentView&, Function<void(Popover&)> place_popover);

    // Called before a prompt opens.
    Function<void()> on_open;
    bool is_asking_user() const;

    // A permission prompt waits, unanswered, while the host is hidden or another window is active. A popup that comes
    // up over an inactive window is closed by the next click or activation anywhere else.
    void host_visibility_changed();
    void update_chrome_style();
    void did_crash();

private:
    bool is_host_shown_to_user() const;
    PasskeyPopover& passkey_popover();
    void show_display_source_picker(ScreenCapture::SelectionOptions, URL::Origin const& origin_of_asking_document, IPC::Reply<Optional<WebView::DisplayCaptureChoice>>);
    void withdraw_display_source_picker();

    QWidget& m_host;
    WebContentView& m_view;
    Function<void(Popover&)> m_place_popover;

    PermissionPromptQueue m_permission_prompts;
    QPointer<PasskeyPopover> m_passkey_popover;
    QPointer<DisplaySourcePicker> m_display_source_picker;
};

}
