/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibURL/Origin.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <UI/Qt/DisplaySources.h>
#include <UI/Qt/Popover.h>

class QKeyEvent;
class QLabel;
class QListWidget;
class QPushButton;
class QShowEvent;

namespace Ladybird {

// Asks the user which screen or window a site may capture, where the browser offers the sources itself rather than the
// system's picker. Share answers with the selected source, as does activating it; Cancel, Escape and clicking outside
// the picker answer with none.
class DisplaySourcePicker final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The requester is what the title names the document that asks by, as requester_name() makes it.
    DisplaySourcePicker(QWidget* parent, QString const& requester, Vector<DisplaySource>);

    // Names the document that asks by its host, and where the site of the tab is another one, which embeds it, names
    // that site too, as a permission prompt names it: the tab shows the user only that site.
    static QString requester_name(URL::Origin const& origin_of_asking_document, URL::Origin const& top_level_origin, bool tab_shows_a_file);

    void update_chrome_style(QPalette const&);

    // Hides the picker while its tab isn't shown in the active window, without answering it.
    void suspend();
    void resume();

    // Closes the picker without an answer, for a choice that is no longer waited for.
    void withdraw();

    Function<void(Optional<WebView::DisplayCaptureChoice>)> on_answer;
    // Runs each time the picker comes up, so whoever shows it can place it by its anchor.
    Function<void()> on_shown;

private:
    virtual bool eventFilter(QObject*, QEvent*) override;
    virtual void keyPressEvent(QKeyEvent*) override;
    virtual void showEvent(QShowEvent*) override;
    virtual void hideEvent(QHideEvent*) override;
    // The window reports that it is inactive only later, so the picker is suspended ahead of that.
    virtual void will_close_for_other_window() override { m_suspended = true; }
    virtual void other_window_was_not_activated() override
    {
        if (m_suspended)
            resume();
    }

    void add_group(QString const& heading, ScreenCapture::SurfaceKind);
    Optional<DisplaySource const&> selected_source() const;
    void finish(Optional<DisplaySource const&>);
    void update_icon();

    Vector<DisplaySource> m_sources;
    QLabel* m_icon_tile { nullptr };
    QListWidget* m_list { nullptr };
    QPushButton* m_share_button { nullptr };
    bool m_finished { false };
    bool m_suspended { false };
};

}
