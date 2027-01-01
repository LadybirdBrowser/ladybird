/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <LibCore/BrowserVersion.h>
#include <LibWebView/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/Theme.h>

#include <QFocusEvent>
#include <QKeyEvent>
#include <QLinearGradient>
#include <QMenu>
#include <QMouseEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPointer>

namespace Ladybird {

// The tile is as large as the all-tabs button beside it.
static constexpr QSize TILE_SIZE { 28, 26 };
// NB: The button is as tall as the tab row it sits in on the strip.
static constexpr int TILE_VERTICAL_MARGIN = 4;
static constexpr QSizeF LOGOMARK_SIZE { 20, 15.3 };
static constexpr qreal PRIVATE_GLYPH_SIZE = 20;

// The private glyph is a domino mask with its eye holes cut out, drawn in a 16 px box scaled to its size.
static void paint_private_glyph(QPainter& painter, QPointF center, QColor const& color)
{
    QPainterPath glyph;
    glyph.setFillRule(Qt::OddEvenFill);
    glyph.moveTo(8, 5.3);
    glyph.cubicTo(9.7, 4.5, 12, 4.1, 13.9, 4.4);
    glyph.cubicTo(14.8, 4.6, 15.1, 5.4, 15, 6.6);
    glyph.cubicTo(14.8, 9.6, 13.5, 11.8, 11.2, 11.8);
    glyph.cubicTo(9.8, 11.8, 8.9, 10.9, 8, 9.9);
    glyph.cubicTo(7.1, 10.9, 6.2, 11.8, 4.8, 11.8);
    glyph.cubicTo(2.5, 11.8, 1.2, 9.6, 1, 6.6);
    glyph.cubicTo(0.9, 5.4, 1.2, 4.6, 2.1, 4.4);
    glyph.cubicTo(4, 4.1, 6.3, 4.5, 8, 5.3);
    glyph.closeSubpath();
    glyph.moveTo(3.1, 7.3);
    glyph.cubicTo(3.5, 8.7, 5.7, 9.1, 6.7, 7.9);
    glyph.cubicTo(6.5, 6.6, 4.1, 6.2, 3.1, 7.3);
    glyph.closeSubpath();
    glyph.moveTo(12.9, 7.3);
    glyph.cubicTo(12.5, 8.7, 10.3, 9.1, 9.3, 7.9);
    glyph.cubicTo(9.5, 6.6, 11.9, 6.2, 12.9, 7.3);
    glyph.closeSubpath();

    painter.save();
    painter.translate(center - QPointF(PRIVATE_GLYPH_SIZE / 2, PRIVATE_GLYPH_SIZE / 2));
    painter.scale(PRIVATE_GLYPH_SIZE / 16, PRIVATE_GLYPH_SIZE / 16);
    painter.setPen(Qt::NoPen);
    painter.setBrush(color);
    painter.drawPath(glyph);
    painter.restore();
}

LadybirdButton::LadybirdButton(WebView::IsPrivate is_private, QWidget* parent)
    : QToolButton(parent)
    , m_is_private(is_private)
{
    setObjectName("LadybirdButton");
    setAccessibleName(is_private == WebView::IsPrivate::Yes ? BROWSER_NAME " menu, private window" : BROWSER_NAME " menu");
    setToolTip(is_private == WebView::IsPrivate::Yes ? BROWSER_NAME " menu, private window" : BROWSER_NAME " menu");
    setFocusPolicy(Qt::TabFocus);
    setPopupMode(QToolButton::InstantPopup);
    setFixedSize(sizeHint());

    setAttribute(Qt::WA_Hover);
}

QSize LadybirdButton::sizeHint() const
{
    return TILE_SIZE + QSize(2 * LADYBIRD_BUTTON_FOCUS_RING_ROOM, 2 * TILE_VERTICAL_MARGIN);
}

QRect LadybirdButton::tile_rect() const
{
    auto top_left = QPoint((width() - TILE_SIZE.width()) / 2, (height() - TILE_SIZE.height()) / 2);
    return { top_left + QPoint(0, m_tile_vertical_offset), TILE_SIZE };
}

// NB: On the tab strip, the button sits on the same line as the tabs, a little below the middle of its own height.
void LadybirdButton::set_tile_vertical_offset(int offset)
{
    if (m_tile_vertical_offset == offset)
        return;
    m_tile_vertical_offset = offset;
    update();
}

void LadybirdButton::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing, true);
    // The button fades back in an inactive window.
    painter.setOpacity(ChromeStyle::window_activity(*this) == ChromeStyle::WindowActivity::Inactive ? 0.55 : 1.0);

    // The tile fills in under the pointer and while the menu is open, as the buttons beside it do. A private window's
    // chrome is dark in either appearance, so its fills are light, and it shows its glyph in place of the logomark.
    auto is_private = m_is_private == WebView::IsPrivate::Yes;
    QRectF tile_rect { this->tile_rect() };
    if (auto colors = ChromeStyle::control_frame_colors(*this); colors.has_value()) {
        auto fill = colors->background;
        if (is_private)
            fill = QColor::fromRgbF(1, 1, 1, isDown() ? 0.16 : 0.12);
        painter.setPen(Qt::NoPen);
        painter.setBrush(fill);
        painter.drawRoundedRect(tile_rect, ChromeStyle::CONTROL_FRAME_RADIUS, ChromeStyle::CONTROL_FRAME_RADIUS);
    }

    if (is_private) {
        paint_private_glyph(painter, tile_rect.center(), QColor(0xd8c8ff));
    } else {
        auto mark_colors = Theme::logomark();
        QRectF logomark_rect { QPointF(), LOGOMARK_SIZE };
        logomark_rect.moveCenter(tile_rect.center());
        QLinearGradient gradient(0, 0, 1, 1);
        gradient.setCoordinateMode(QGradient::ObjectMode);
        gradient.setColorAt(0, mark_colors.start);
        gradient.setColorAt(1, mark_colors.end);
        paint_logomark(painter, logomark_rect, gradient);
    }

    // Focus is ringed only when it came from the keyboard.
    if (hasFocus() && m_has_keyboard_focus) {
        painter.setOpacity(1);
        ChromeStyle::paint_focus_ring(painter, tile_rect, ChromeStyle::CONTROL_FRAME_RADIUS);
    }
}

void LadybirdButton::focusInEvent(QFocusEvent* event)
{
    m_has_keyboard_focus = first_is_one_of(event->reason(), Qt::TabFocusReason, Qt::BacktabFocusReason, Qt::ShortcutFocusReason);
    QToolButton::focusInEvent(event);
}

// Menus open as the button is pressed, so pressing, dragging to an item and releasing chooses it.
void LadybirdButton::mousePressEvent(QMouseEvent* event)
{
    if (event->button() == Qt::LeftButton) {
        show_menu();
        return;
    }
    QToolButton::mousePressEvent(event);
}

void LadybirdButton::keyPressEvent(QKeyEvent* event)
{
    if (first_is_one_of(event->key(), Qt::Key_Select, Qt::Key_Space, Qt::Key_Return, Qt::Key_Enter, Qt::Key_Down)) {
        show_menu();
        return;
    }
    QToolButton::keyPressEvent(event);
}

void LadybirdButton::show_menu()
{
    auto* menu = this->menu();
    if (!menu)
        return;

    bring_anchor_into_view(*this);
    setDown(true);
    // The menu hangs from the tile's bottom left corner, a few points below it. In a sidebar on the right, it hangs from
    // the bottom right corner.
    auto position = QPoint((width() - TILE_SIZE.width()) / 2, (height() + TILE_SIZE.height()) / 2 + 4);
    if (auto* window = qobject_cast<BrowserWindow*>(this->window()))
        position.rx() += window->toolbar().menu_offset_toward_page(*menu, TILE_SIZE.width());
    QPointer<LadybirdButton> button = this;
    menu->exec(mapToGlobal(position));
    if (!button)
        return;
    setDown(false);
}

}
