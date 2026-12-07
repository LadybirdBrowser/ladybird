/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/kmalloc.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/Popover.h>

#include <QApplication>
#include <QFrame>
#include <QPointer>
#include <QScrollArea>
#include <QScrollBar>
#include <QWheelEvent>
#include <QWidget>
#include <QWindow>

using Ladybird::MessagePopover;

// NB: QApplication passes a wheel event that a widget ignores on to its parent only for events that came from the
//     system. QEvent lets this class, which QtTest uses for the same, mark an event as such.
class QSpontaneKeyEvent {
public:
    static void set_spontaneous(QEvent& event) { event.setSpontaneous(); }
};

namespace {

class WheelRecorder final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    using QWidget::QWidget;

    int wheel_events { 0 };
    QPointF last_position;

private:
    virtual void wheelEvent(QWheelEvent* event) override
    {
        ++wheel_events;
        last_position = event->position();
        event->accept();
    }
};

}

static void scroll_at(QWidget& window, QPoint global_position)
{
    QWheelEvent event(window.windowHandle()->mapFromGlobal(QPointF(global_position)), QPointF(global_position), QPoint(0, -30), QPoint(0, -120), Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false);
    // NB: QApplication::sendEvent() would mark the event as not from the system again.
    QSpontaneKeyEvent::set_spontaneous(event);
    static_cast<QObject*>(window.windowHandle())->event(&event);
    QApplication::processEvents();
}

TEST_CASE(scrolling_over_an_open_popover_or_beside_it_scrolls_the_window_below)
{
    QWidget window;
    window.resize(1000, 600);
    auto* page = new WheelRecorder(&window);
    page->setGeometry(0, 0, 1000, 300);
    auto* scroll_area = new QScrollArea(&window);
    scroll_area->setGeometry(0, 300, 1000, 300);
    auto* content = new QWidget;
    content->setFixedSize(900, 3000);
    scroll_area->setWidget(content);
    window.show();
    QApplication::processEvents();

    QPointer popover = new MessagePopover(&window, 400, "Ladybird 2026.49.2 is available", "You're on 2026.48.0.", {}, { "Install update", {} });
    popover->setAttribute(Qt::WA_DeleteOnClose);
    popover->set_passes_scrolling_through(true);
    popover->move(window.mapToGlobal(QPoint(300, 0)));
    popover->show();
    QApplication::processEvents();
    EXPECT_EQ(QApplication::activePopupWidget(), popover.data());

    scroll_at(window, page->mapToGlobal(QPoint(100, 100)));
    EXPECT_EQ(page->wheel_events, 1);
    EXPECT_EQ(page->last_position, QPointF(100, 100));

    auto over_card = popover->card().mapToGlobal(popover->card().rect().center());
    scroll_at(window, over_card);
    EXPECT_EQ(page->wheel_events, 2);
    EXPECT_EQ(page->last_position, QPointF(page->mapFromGlobal(over_card)));

    scroll_at(window, scroll_area->mapToGlobal(QPoint(100, 100)));
    EXPECT(scroll_area->verticalScrollBar()->value() > 0);

    EXPECT(popover && popover->isVisible());
    popover->close();
}
