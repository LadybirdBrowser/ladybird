/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/TabBar.h>
#include <UI/Qt/Theme.h>

#include <QAbstractAnimation>
#include <QApplication>
#include <QCoreApplication>
#include <QImage>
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

TEST_CASE(selected_horizontal_tab_has_a_flat_fill_and_an_open_bottom)
{
    Ladybird::TabBar bar(nullptr);
    populate_tab_bar(bar, 2);
    bar.setTabText(0, {});
    auto center = bar.tabRect(0).center().x();
    QImage image(bar.size(), QImage::Format_ARGB32_Premultiplied);
    image.fill(Qt::transparent);
    bar.render(&image, {}, {}, {});

    auto surface = image.pixelColor(center, 20);
    EXPECT_EQ(surface.alpha(), 255);
    EXPECT_EQ(image.pixelColor(center, bar.height() - 1), surface);
    EXPECT_EQ(image.pixelColor(center, 11), surface);
    EXPECT_EQ(image.pixelColor(center, 5), surface);
    if (Ladybird::Theme::has_increased_contrast()) {
        EXPECT_EQ(image.pixelColor(center, 4), Ladybird::Theme::chrome(bar).divider);
    } else {
        EXPECT_EQ(image.pixelColor(center, 4).alpha(), 0);
    }
}

TEST_CASE(selected_sidebar_tabs_have_a_flat_fill)
{
    static constexpr auto card_top = 3;
    static constexpr auto card_bottom = 33;

    for (auto layout : { Ladybird::TabLayout::VerticalExpanded, Ladybird::TabLayout::VerticalCollapsed }) {
        Ladybird::TabBar bar(nullptr);
        bar.set_tab_layout(layout);
        bar.setExpanding(false);
        bar.setUsesScrollButtons(false);
        bar.addTab(QString {});
        bar.addTab(QString {});
        auto width = layout == Ladybird::TabLayout::VerticalExpanded ? 200 : 40;
        bar.set_available_width(width);
        bar.resize(width, 70);
        QImage image(bar.size(), QImage::Format_ARGB32_Premultiplied);
        image.fill(Qt::transparent);
        bar.render(&image, {}, {}, {});

        auto center = width / 2;
        auto surface = Ladybird::Theme::chrome(bar).sidebar_active_tab;
        EXPECT_EQ(image.pixelColor(center, 6), surface);
        EXPECT_EQ(image.pixelColor(center, card_bottom - 2), surface);
        if (Ladybird::Theme::has_increased_contrast()) {
            EXPECT_NE(image.pixelColor(center, card_top), surface);
            EXPECT(image.pixelColor(center, card_bottom).alpha() > 0);
            EXPECT_NE(image.pixelColor(center, card_bottom), surface);
        } else {
            EXPECT_EQ(image.pixelColor(center, card_top), surface);
            EXPECT_EQ(image.pixelColor(center, card_bottom).alpha(), 0);
        }
    }
}

TEST_CASE(badges_of_collapsed_sidebar_tabs_are_not_clipped)
{
    Ladybird::TabBar bar(nullptr);
    bar.set_tab_layout(Ladybird::TabLayout::VerticalCollapsed);
    bar.setExpanding(false);
    bar.setUsesScrollButtons(false);
    bar.addTab(QString {});

    auto* close_button = new Ladybird::TabBarButton({}, Ladybird::TabBarButton::Role::Close);
    bar.set_tab_close_button(0, close_button);
    auto* audio_button = new Ladybird::TabBarButton({}, Ladybird::TabBarButton::Role::Audio);
    bar.set_tab_audio_button(0, audio_button);

    bar.set_available_width(40);
    bar.resize(static_cast<QWidget&>(bar).sizeHint());
    bar.refresh_tab_layout();

    // The close button is above the favicon, and the audio button is below it.
    EXPECT(close_button->y() < audio_button->y());
    EXPECT(bar.rect().contains(close_button->geometry()));
    EXPECT(bar.rect().contains(audio_button->geometry()));
}

static String tab_at_position(Ladybird::TabBar const& bar, QPoint point)
{
    auto tooltip = bar.tooltip_at(point);
    return tooltip.has_value() ? ak_string_from_qstring(tooltip->text) : String {};
}

static void check_tab_title_fade(Ladybird::TabLayout layout, int width, int title_end, qreal scale)
{
    Ladybird::TabBar bar(nullptr);
    bar.set_tab_layout(layout);
    bar.setExpanding(false);
    bar.setUsesScrollButtons(false);
    bar.addTab(QStringLiteral("GitHub - LibWeb"));
    bar.addTab(QString {});
    bar.setCurrentIndex(1);

    // Leave the unselected tab's background transparent so the pixels give us the glyphs' coverage directly.
    auto render = [&](int bar_width) {
        bar.resize(bar_width, 70);
        bar.set_available_width(bar_width);
        QImage image(bar.size() * scale, QImage::Format_ARGB32_Premultiplied);
        image.setDevicePixelRatio(scale);
        image.fill(Qt::transparent);
        bar.render(&image, {}, {}, {});
        return image;
    };

    auto reference = render(460);
    auto faded = render(width);
    bar.setTabText(0, {});
    auto blank = render(width);
    auto title_start = qRound(38 * scale);
    int differences = 0;
    bool has_solid_text = false;
    bool has_faded_text = false;
    for (int x = title_start; x < qRound(title_end * scale); ++x) {
        auto opacity = clamp((title_end * scale - x - 0.5) / (24 * scale), 0.0, 1.0);
        for (int y = 0; y < qRound(32 * scale); ++y) {
            auto actual = qAlpha(faded.pixel(x, y));
            auto expected = qRound(qAlpha(reference.pixel(x, y)) * opacity);
            if (abs(actual - expected) > 2)
                ++differences;
            if (opacity == 1)
                has_solid_text |= actual > 0;
            else
                has_faded_text |= actual > 0;
        }
    }
    if (differences)
        warnln("Tab bar width {} at scale {}: {} mismatched title pixels", width, scale, differences);
    EXPECT_EQ(differences, 0);
    EXPECT_EQ(has_solid_text, layout == Ladybird::TabLayout::Horizontal);
    EXPECT(has_faded_text);
    EXPECT(faded.copy(0, 0, title_start, faded.height()) == blank.copy(0, 0, title_start, blank.height()));
}

TEST_CASE(cut_tab_title_fades_without_splitting_glyphs)
{
    // Subpixel antialiasing gives text drawn into an image different coverage even at an integer device pixel ratio.
    auto font = QApplication::font();
    ScopeGuard restore_font = [font] { QApplication::setFont(font); };
    font.setStyleStrategy(QFont::NoSubpixelAntialias);
    QApplication::setFont(font);

    // Both titles start at x=38. The horizontal tab has 3px before the fade and the vertical one has just 19px in all.
    for (auto scale : { 1.0, 1.25, 1.5, 2.0 }) {
        check_tab_title_fade(Ladybird::TabLayout::Horizontal, 140, 65, scale);
        check_tab_title_fade(Ladybird::TabLayout::VerticalExpanded, 70, 57, scale);
    }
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
