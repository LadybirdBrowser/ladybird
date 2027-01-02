/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <QHBoxLayout>
#include <QVBoxLayout>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionSidePanel.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/PagePrompts.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>

namespace Ladybird {

static constexpr int HEADER_HEIGHT = 36;
static constexpr int HEADER_ICON_SIZE = 16;

ExtensionSidePanel::ExtensionSidePanel(BrowserWindow& window, Optional<u64> hub_view_id, String extension_id)
    : DockedPanel(&window.tab_widget().page_column(), DockSide::Right, { .minimum = minimum_width, .by_default = default_width }, {})
    , m_window(window)
    , m_extension_id(AK::move(extension_id))
{
    auto* column = &content();
    auto* column_layout = new QVBoxLayout(column);
    column_layout->setContentsMargins(0, 0, 0, 0);
    column_layout->setSpacing(0);

    m_header = new QWidget(column);
    m_header->setFixedHeight(HEADER_HEIGHT);
    auto* header_layout = new QHBoxLayout(m_header);
    header_layout->setContentsMargins(8, 0, 4, 0);
    header_layout->setSpacing(6);
    m_icon = new QToolButton(m_header);
    m_icon->setAutoRaise(true);
    m_icon->setAttribute(Qt::WA_TransparentForMouseEvents);
    m_icon->setIconSize(QSize(HEADER_ICON_SIZE, HEADER_ICON_SIZE));
    m_icon->setFocusPolicy(Qt::NoFocus);
    header_layout->addWidget(m_icon, 0, Qt::AlignVCenter);
    m_title = new QLabel(m_header);
    m_title->setTextFormat(Qt::PlainText);
    m_title->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    header_layout->addWidget(m_title, 1, Qt::AlignVCenter);
    m_close_button = new QToolButton(m_header);
    m_close_button->setObjectName("closeButton");
    m_close_button->setAutoRaise(true);
    m_close_button->setIconSize(QSize(HEADER_ICON_SIZE, HEADER_ICON_SIZE));
    m_close_button->setFocusPolicy(Qt::NoFocus);
    m_close_button->setToolTip("Close");
    connect(m_close_button, &QToolButton::clicked, this, [this] {
        m_window.close_extension_side_panel(*this);
    });
    header_layout->addWidget(m_close_button, 0, Qt::AlignVCenter);
    column_layout->addWidget(m_header);

    WebContentViewInitialState state {
        .is_private = window.is_private(),
        .maximum_frames_per_second = window.refresh_rate(),
        .display_id = window.display_id(),
        .high_dynamic_range_headroom = window.high_dynamic_range_headroom(),
        .owner_view_id = {},
        .id_of_page_host_in_hub = {},
        .is_tab = false,
    };
    m_view = new WebContentView(column, hub_view_id, state);
    m_view->set_window_position({ window.x(), window.y() });
    m_view->set_window_size({ window.width(), window.height() });
    m_view->show_in_page_host_of_its_own();
#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    m_view->page_host()->set_clip_page_window_to_widget(true);
#endif
    column_layout->addWidget(m_view, 1);

    auto* dialogs = new PageDialogs(*m_view);
    dialogs->page_icon = [this] { return m_icon->icon(); };
    m_view->on_top_level_navigation_commit = [dialogs](bool) { dialogs->did_commit_navigation(); };
    m_page_prompts = make<PagePrompts>(*this, *m_view, [this](Popover& popover) {
        move_popover_below(popover, *m_header, PopoverAlignment::Leading);
    });
}

ExtensionSidePanel::~ExtensionSidePanel() = default;

bool ExtensionSidePanel::event(QEvent* event)
{
    if (m_page_prompts && first_is_one_of(event->type(), QEvent::Show, QEvent::Hide, QEvent::WindowActivate, QEvent::WindowDeactivate))
        m_page_prompts->host_visibility_changed();
    return DockedPanel::event(event);
}

void ExtensionSidePanel::set_header(QString const& title, QIcon const& icon)
{
    m_title->setText(title);
    m_title->setToolTip(title);
    m_icon->setIcon(icon);
    m_icon->setVisible(!icon.isNull());
}

int ExtensionSidePanel::maximum_panel_size() const
{
    return m_window.width() / 2;
}

void ExtensionSidePanel::user_did_resize_to(int width)
{
    auto tabs = Application::settings().tab_settings();
    tabs.extension_side_panel_width = clamp(width, 0, NumericLimits<u16>::max());
    Application::settings().set_tab_settings(tabs);
}

void ExtensionSidePanel::update_chrome_style()
{
    auto palette = Theme::chrome_palette(m_window);
    setPalette(palette);
    m_page_prompts->update_chrome_style();

    // The header continues the toolbar, whose colors Qt's palette may not have.
    auto const& colors = Theme::chrome(palette);
    auto header_palette = palette;
    header_palette.setColor(QPalette::Window, colors.toolbar);
    header_palette.setColor(QPalette::WindowText, colors.toolbar_text.isValid() ? colors.toolbar_text : colors.text);
    for (auto* widget : { m_header, &resize_handle() }) {
        widget->setAutoFillBackground(true);
        widget->setPalette(header_palette);
    }
    m_close_button->setIcon(create_chrome_icon(ChromeIcon::Close, palette, ChromeStyle::window_activity(*this), HEADER_ICON_SIZE));
}

}
