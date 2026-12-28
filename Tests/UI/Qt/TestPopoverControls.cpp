/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/AllTabsPopover.h>
#include <UI/Qt/BookmarkPopover.h>
#include <UI/Qt/Theme.h>

#include <QImage>
#include <QLineEdit>
#include <QPushButton>

TEST_CASE(popover_fields_and_buttons_in_dark_mode)
{
    auto preference = Ladybird::Theme::desktop_prefers_dark();
    ScopeGuard restore = [&] { Ladybird::Theme::set_desktop_prefers_dark(preference); };
    Ladybird::Theme::set_desktop_prefers_dark(true);

    QWidget window;
    Ladybird::AllTabsPopover tabs(&window);
    tabs.update_chrome_style(window.palette());
    tabs.set_tabs({ {} });
    auto* search = tabs.findChild<QLineEdit*>();
    VERIFY(search);
    EXPECT(search->placeholderText() == QStringLiteral("Search 1 tab"));
    tabs.set_tabs({ {}, {} });
    EXPECT(search->placeholderText() == QStringLiteral("Search 2 tabs"));

    Ladybird::BookmarkPopover bookmark(&window);
    bookmark.update_chrome_style(window.palette());
    auto* name = bookmark.findChild<QLineEdit*>();
    VERIFY(name);

    for (auto* field : { search, name }) {
        field->ensurePolished();
        field->resize(240, field->sizeHint().height());
        EXPECT_EQ(field->height(), 28);
        QImage image(field->size(), QImage::Format_ARGB32_Premultiplied);
        image.fill(Ladybird::Theme::panel().surface);
        field->render(&image);
        EXPECT_EQ(image.pixelColor(210, 14), Ladybird::Theme::panel().page);
    }

    for (auto* button : bookmark.findChildren<QPushButton*>()) {
        button->ensurePolished();
        button->resize(button->sizeHint());
        EXPECT_EQ(button->height(), 28);
        QImage image(button->size(), QImage::Format_ARGB32_Premultiplied);
        image.fill(Ladybird::Theme::panel().surface);
        button->render(&image, {}, {}, {});
        if (!Ladybird::Theme::has_increased_contrast())
            EXPECT(image.pixelColor(12, 0).lightness() > image.pixelColor(12, 5).lightness());
    }
}
