/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/WindowControlButton.h>

#include <QImage>
#include <QWidget>

using Ladybird::ControlButton;
using Ladybird::WindowControlButton;

static constexpr QSize ICON_SIZE { 16, 16 };
static constexpr QSize BUTTON_SIZE { 38, 38 };

static QImage draw_button(ControlButton type, bool is_maximized = false)
{
    QWidget window;
    window.resize(200, 100);
    WindowControlButton button(type, {}, ICON_SIZE, BUTTON_SIZE, &window);
    button.set_round(true);
    if (is_maximized)
        window.setWindowState(Qt::WindowMaximized);
    return button.grab().toImage();
}

TEST_CASE(the_maximize_button_of_a_maximized_window_offers_to_restore_it)
{
    EXPECT(draw_button(ControlButton::Maximize) != draw_button(ControlButton::Maximize, true));
}
