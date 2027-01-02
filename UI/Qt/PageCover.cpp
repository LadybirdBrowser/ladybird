/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/PageCover.h>
#include <UI/Qt/Theme.h>

#include <QPainter>

namespace Ladybird {

bool is_input_meant_for_the_page(QEvent::Type type)
{
    switch (type) {
    case QEvent::ContextMenu:
    case QEvent::DragEnter:
    case QEvent::DragLeave:
    case QEvent::DragMove:
    case QEvent::Drop:
    case QEvent::KeyPress:
    case QEvent::KeyRelease:
    case QEvent::MouseButtonDblClick:
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonRelease:
    case QEvent::MouseMove:
    case QEvent::NativeGesture:
    case QEvent::TabletMove:
    case QEvent::TabletPress:
    case QEvent::TabletRelease:
    case QEvent::TouchBegin:
    case QEvent::TouchCancel:
    case QEvent::TouchEnd:
    case QEvent::TouchUpdate:
    case QEvent::Wheel:
        return true;
    default:
        return false;
    }
}

PageCover::PageCover(QWidget* parent, Color color)
    : QWidget(parent)
    , m_color(color)
{
    setObjectName("LadybirdPageCover");
    setCursor(Qt::ArrowCursor);
    // The keys that the user presses go to the cover while the page is under it.
    setFocusPolicy(Qt::StrongFocus);
    setAcceptDrops(true);
    setMouseTracking(true);
    setGeometry(parent->rect());
    parent->installEventFilter(this);
    hide();
}

QColor PageCover::color() const
{
    return m_color == Color::OfPages ? Theme::panel().page : Theme::panel().surface;
}

void PageCover::set_covers_page(bool covers_page)
{
    if (m_covers_page == covers_page)
        return;
    m_covers_page = covers_page;

    if (covers_page) {
        setGeometry(parentWidget()->rect());
        show();
        // The dialogs of the view open over the cover.
        lower();
        if (parentWidget()->hasFocus())
            setFocus(Qt::OtherFocusReason);
    } else {
        auto had_focus = hasFocus();
        hide();
        if (had_focus)
            parentWidget()->setFocus(Qt::OtherFocusReason);
    }

    if (on_cover_color_change)
        on_cover_color_change(covers_page ? Optional<QColor> { color() } : OptionalNone {});
}

bool PageCover::event(QEvent* event)
{
    if (event->type() == QEvent::PaletteChange && m_covers_page) {
        update();
        if (on_cover_color_change)
            on_cover_color_change(color());
    }

    if (is_input_meant_for_the_page(event->type())) {
        event->accept();
        return true;
    }
    return QWidget::event(event);
}

bool PageCover::eventFilter(QObject* object, QEvent* event)
{
    if (object == parentWidget() && event->type() == QEvent::Resize)
        setGeometry(parentWidget()->rect());

    // A dialog of the view takes this focus first while it is open.
    if (object == parentWidget() && event->type() == QEvent::FocusIn && m_covers_page) {
        setFocus(Qt::OtherFocusReason);
        return true;
    }

    return QWidget::eventFilter(object, event);
}

void PageCover::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.fillRect(rect(), color());
}

}
