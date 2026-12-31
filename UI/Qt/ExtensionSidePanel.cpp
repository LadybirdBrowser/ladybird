/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <QHBoxLayout>
#include <QMouseEvent>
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
static constexpr int RESIZE_HANDLE_WIDTH = 4;

ExtensionSidePanel::ExtensionSidePanel(BrowserWindow& window, Optional<u64> hub_view_id, String extension_id)
    : QWidget(&window.tab_widget().page_column())
    , m_window(window)
    , m_extension_id(AK::move(extension_id))
{
    setAutoFillBackground(true);
    auto* layout = new QHBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);

    m_resize_handle = new QWidget(this);
    m_resize_handle->setFixedWidth(RESIZE_HANDLE_WIDTH);
    m_resize_handle->setCursor(Qt::SplitHCursor);
    m_resize_handle->installEventFilter(this);
    layout->addWidget(m_resize_handle);

    auto* column = new QWidget(this);
    auto* column_layout = new QVBoxLayout(column);
    column_layout->setContentsMargins(0, 0, 0, 0);
    column_layout->setSpacing(0);
    layout->addWidget(column, 1);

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
    return QWidget::event(event);
}

void ExtensionSidePanel::set_header(QString const& title, QIcon const& icon)
{
    m_title->setText(title);
    m_title->setToolTip(title);
    m_icon->setIcon(icon);
    m_icon->setVisible(!icon.isNull());
}

void ExtensionSidePanel::set_panel_width(int width)
{
    m_width = width;
    update_width();
}

void ExtensionSidePanel::apply_width(int width)
{
    setFixedWidth(clamp(width, minimum_width, max(minimum_width, m_window.width() / 2)));
}

bool ExtensionSidePanel::eventFilter(QObject* watched, QEvent* event)
{
    if (watched != m_resize_handle)
        return QWidget::eventFilter(watched, event);
    switch (event->type()) {
    case QEvent::MouseButtonPress: {
        auto* mouse_event = static_cast<QMouseEvent*>(event);
        if (mouse_event->button() != Qt::LeftButton)
            break;
        m_drag_start_x = mouse_event->globalPosition().toPoint().x();
        m_drag_start_width = width();
        return true;
    }
    case QEvent::MouseMove: {
        if (!m_drag_start_x.has_value())
            break;
        auto* mouse_event = static_cast<QMouseEvent*>(event);
        auto delta = *m_drag_start_x - mouse_event->globalPosition().toPoint().x();
        apply_width(m_drag_start_width + delta);
        return true;
    }
    case QEvent::MouseButtonRelease: {
        if (!m_drag_start_x.has_value() || static_cast<QMouseEvent*>(event)->button() != Qt::LeftButton)
            break;
        m_drag_start_x = {};
        if (width() == m_drag_start_width)
            return true;
        m_width = width();
        auto tabs = Application::settings().tab_settings();
        tabs.extension_side_panel_width = clamp(m_width, 0, NumericLimits<u16>::max());
        Application::settings().set_tab_settings(tabs);
        return true;
    }
    default:
        break;
    }
    return QWidget::eventFilter(watched, event);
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
    for (auto* widget : { m_header, m_resize_handle }) {
        widget->setAutoFillBackground(true);
        widget->setPalette(header_palette);
    }
    m_close_button->setIcon(create_chrome_icon(ChromeIcon::Close, palette, ChromeStyle::window_activity(*this), HEADER_ICON_SIZE));
}

}
