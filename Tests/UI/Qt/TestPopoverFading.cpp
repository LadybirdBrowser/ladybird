/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AK/kmalloc.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/Popover.h>

#include <QApplication>
#include <QElapsedTimer>
#include <QFrame>
#include <QVBoxLayout>
#include <QWidget>

using Ladybird::Popover;

namespace {

// A popover whose content takes a new size while it is open, as the page of an extension's popup does once it loads.
class ResizingPopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ResizingPopover(QWidget* parent)
        : Popover(parent)
    {
        auto* layout = new QVBoxLayout(&card());
        layout->setContentsMargins(0, 0, 0, 0);
        m_content = new QWidget(&card());
        m_content->setFixedSize(40, 20);
        layout->addWidget(m_content);
        adjustSize();
    }

    QWidget& content() { return *m_content; }

    void set_content_size(QSize size)
    {
        m_content->setFixedSize(size);
        card().layout()->activate();
        adjustSize();
    }

private:
    QWidget* m_content { nullptr };
};

}

static void wait_until(Function<bool()> condition)
{
    QElapsedTimer timer;
    timer.start();
    while (!condition() && timer.elapsed() < 2000)
        QApplication::processEvents(QEventLoop::AllEvents, 10);
}

// Where windows blend with the desktop, the card is hidden behind a picture of it as the popover fades in.
TEST_CASE(content_that_grows_as_the_popover_fades_in_resizes_the_card)
{
    QWidget window;
    window.resize(800, 600);
    window.show();
    QApplication::processEvents();

    auto* popover = new ResizingPopover(&window);
    popover->show();
    popover->set_content_size({ 300, 200 });

    wait_until([&] { return popover->card().isVisible(); });
    QApplication::processEvents();
    EXPECT(popover->card().isVisible());
    EXPECT(popover->card().rect().contains(popover->content().geometry()));
    EXPECT(popover->rect().contains(popover->card().geometry()));
    EXPECT_EQ(popover->card().contentsRect().size(), QSize(300, 200));

    delete popover;
}

TEST_CASE(content_that_shrinks_as_the_popover_fades_in_resizes_the_card)
{
    QWidget window;
    window.resize(800, 600);
    window.show();
    QApplication::processEvents();

    auto* popover = new ResizingPopover(&window);
    popover->set_content_size({ 300, 200 });
    popover->show();
    popover->set_content_size({ 120, 60 });

    wait_until([&] { return popover->card().isVisible(); });
    QApplication::processEvents();
    EXPECT(popover->card().isVisible());
    EXPECT_EQ(popover->card().contentsRect().size(), QSize(120, 60));

    delete popover;
}
