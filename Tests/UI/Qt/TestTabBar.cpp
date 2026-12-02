/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/TabBar.h>

#include <QAbstractAnimation>
#include <QCoreApplication>
#include <QMouseEvent>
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

TEST_CASE(minimum_width_preset_determines_whether_horizontal_tabs_fit_in_the_strip)
{
    Ladybird::TabBar bar(nullptr);
    populate_tab_bar(bar, 6);
    EXPECT(bar.tabRect(5).right() < bar.width());

    bar.set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset::Medium);
    EXPECT_EQ(bar.tabRect(1).width(), 112);
    EXPECT(bar.tabRect(5).right() >= bar.width());

    bar.set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset::Large);
    EXPECT_EQ(bar.tabRect(1).width(), 232);

    bar.setCurrentIndex(5);
    bar.set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset::Small);
    EXPECT(bar.tabRect(5).right() < bar.width());
    EXPECT_EQ(tab_at_position(bar, { bar.width() - 20, bar.height() / 2 }), "5"_string);
}

TEST_CASE(horizontal_wheel_ticks_retarget_the_pending_destination)
{
    if (Ladybird::SystemAppearance::prefers_reduced_motion())
        return;

    Ladybird::TabBar bar(nullptr);
    populate_tab_bar(bar, 6);
    bar.set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset::Medium);

    auto position = bar.tabRect(0).center();
    for (int angle_delta : { -120, -120, 120 }) {
        QWheelEvent wheel_event(position, bar.mapToGlobal(position), {}, { 0, angle_delta }, Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false);
        QCoreApplication::sendEvent(&bar, &wheel_event);
        EXPECT(wheel_event.isAccepted());
    }
    EXPECT_EQ(tab_at_position(bar, position), "0"_string);

    auto advance_animations_to = [&](int milliseconds) {
        for (auto* animation : bar.findChildren<QAbstractAnimation*>()) {
            if (animation->state() == QAbstractAnimation::Running)
                animation->setCurrentTime(milliseconds);
        }
    };
    advance_animations_to(100);
    EXPECT_EQ(tab_at_position(bar, { bar.tabRect(0).right(), position.y() }), "1"_string);
    EXPECT_EQ(tab_at_position(bar, position), "0"_string);
    advance_animations_to(400);
    EXPECT_EQ(tab_at_position(bar, position), "1"_string);
    EXPECT_EQ(bar.currentIndex(), 0);
}

TEST_CASE(pressing_a_tab_close_button_stops_wheel_scrolling)
{
    if (Ladybird::SystemAppearance::prefers_reduced_motion())
        return;

    Ladybird::TabBar bar(nullptr);
    populate_tab_bar(bar, 6);

    auto* close_button = new Ladybird::TabBarButton({}, Ladybird::TabBarButton::Role::Close);
    bar.set_tab_close_button(2, close_button);
    bar.set_horizontal_tab_min_width_preset(WebView::HorizontalTabMinWidthPreset::Medium);
    EXPECT(close_button->isVisible());

    auto button_position = close_button->rect().center();
    auto global_position = close_button->mapToGlobal(button_position);
    QWheelEvent wheel_event(bar.mapFromGlobal(global_position), global_position, {}, { 0, -120 }, Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false);
    QCoreApplication::sendEvent(&bar, &wheel_event);
    EXPECT(wheel_event.isAccepted());

    QMouseEvent press(QEvent::MouseButtonPress, button_position, global_position, Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
    QCoreApplication::sendEvent(close_button, &press);
    EXPECT(close_button->isDown());
    for (auto* animation : bar.findChildren<QAbstractAnimation*>()) {
        if (animation->state() == QAbstractAnimation::Running)
            animation->setCurrentTime(400);
    }

    EXPECT(close_button->mapToGlobal(button_position) == global_position);
}
