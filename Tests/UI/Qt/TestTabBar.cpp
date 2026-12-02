/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/TabBar.h>

#include <QCoreApplication>
#include <QWheelEvent>

static void populate_tab_bar(Ladybird::TabBar& bar, int tab_count)
{
    bar.setUsesScrollButtons(false);
    bar.setExpanding(false);
    bar.resize(400, 35);
    bar.set_available_width(bar.width());
    for (int index = 0; index < tab_count; ++index) {
        auto title = QString::number(index);
        bar.addTab(title);
        bar.setTabToolTip(index, title);
    }
    bar.show();
}

static String tab_at_position(Ladybird::TabBar const& bar, QPoint point)
{
    auto tooltip = bar.tooltip_at(point);
    return tooltip.has_value() ? ak_string_from_qstring(tooltip->text) : String {};
}

TEST_CASE(horizontal_tabs_can_scroll_back_with_the_last_tab_selected)
{
    Ladybird::TabBar bar(nullptr);
    populate_tab_bar(bar, 28);

    auto last_tab_index = bar.count() - 1;
    auto last_tab_title = String::number(last_tab_index);
    QPoint near_right_edge { bar.width() - 20, bar.height() / 2 };
    EXPECT_NE(tab_at_position(bar, near_right_edge), last_tab_title);

    bar.setCurrentIndex(last_tab_index);
    EXPECT_EQ(tab_at_position(bar, near_right_edge), last_tab_title);

    QPoint near_left_edge { 20, bar.height() / 2 };
    QPoint pixel_delta { 0, bar.width() / 3 };
    for (int step = 0; step < 2; ++step) {
        QWheelEvent wheel_event(near_left_edge, bar.mapToGlobal(near_left_edge), pixel_delta, {}, Qt::NoButton, Qt::NoModifier, Qt::ScrollUpdate, false);
        QCoreApplication::sendEvent(&bar, &wheel_event);
        EXPECT(wheel_event.isAccepted());
    }
    EXPECT_EQ(tab_at_position(bar, near_left_edge), "0"_string);
    EXPECT_EQ(bar.currentIndex(), last_tab_index);
}
