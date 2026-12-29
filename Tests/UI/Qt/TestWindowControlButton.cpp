/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WindowControlButton.h>

#include <QApplication>
#include <QDir>
#include <QFile>
#include <QIcon>
#include <QImage>
#include <QTemporaryDir>
#include <QVBoxLayout>
#include <QWidget>

using Ladybird::ControlButton;
using Ladybird::WindowControlButton;
namespace ChromeStyle = Ladybird::ChromeStyle;
namespace Theme = Ladybird::Theme;

static constexpr QSize ICON_SIZE { 16, 16 };
static constexpr QSize BUTTON_SIZE { 38, 38 };

// An icon theme whose icons each fill one quarter of their canvas with green, which no button is drawn in.
class TestIconTheme {
public:
    explicit TestIconTheme(QStringList const& icons)
        : m_previous_search_paths(QIcon::themeSearchPaths())
        , m_previous_name(QIcon::themeName())
        , m_previous_fallback_name(QIcon::fallbackThemeName())
    {
        QDir directory(m_directory.path());
        EXPECT(directory.mkpath("Test/16x16/actions"));
        QFile index(directory.filePath("Test/index.theme"));
        EXPECT(index.open(QIODevice::WriteOnly));
        index.write("[Icon Theme]\nName=Test\nDirectories=16x16/actions\n[16x16/actions]\nSize=16\nType=Fixed\n");
        index.close();

        for (qsizetype i = 0; i < icons.size(); ++i) {
            QImage image(ICON_SIZE, QImage::Format_ARGB32_Premultiplied);
            image.fill(Qt::transparent);
            for (int y = 0; y < 8; ++y) {
                for (int x = 0; x < 8; ++x)
                    image.setPixelColor(x + (i % 2) * 8, y + (i / 2) * 8, Qt::green);
            }
            EXPECT(image.save(directory.filePath(QString("Test/16x16/actions/%1.png").arg(icons[i]))));
        }

        QIcon::setThemeSearchPaths({ m_directory.path() });
        QIcon::setFallbackThemeName({});
        QIcon::setThemeName("Test");
    }

    ~TestIconTheme()
    {
        QIcon::setThemeSearchPaths(m_previous_search_paths);
        QIcon::setFallbackThemeName(m_previous_fallback_name);
        QIcon::setThemeName(m_previous_name);
    }

private:
    QTemporaryDir m_directory;
    QStringList m_previous_search_paths;
    QString m_previous_name;
    QString m_previous_fallback_name;
};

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

static bool has_green_pixel(QImage const& image)
{
    for (int y = 0; y < image.height(); ++y) {
        for (int x = 0; x < image.width(); ++x) {
            auto color = image.pixelColor(x, y);
            if (color.green() > color.red() + 64 && color.green() > color.blue() + 64)
                return true;
        }
    }
    return false;
}

TEST_CASE(round_buttons_show_the_icons_of_the_icon_theme_in_their_own_color)
{
    auto own_minimize = draw_button(ControlButton::Minimize);
    auto own_close = draw_button(ControlButton::Close);

    TestIconTheme theme({ "window-minimize-symbolic", "window-maximize-symbolic", "window-restore-symbolic", "window-close-symbolic" });
    auto minimize = draw_button(ControlButton::Minimize);
    auto maximize = draw_button(ControlButton::Maximize);
    auto restore = draw_button(ControlButton::Maximize, true);
    auto close = draw_button(ControlButton::Close);

    EXPECT(minimize != own_minimize);
    EXPECT(close != own_close);
    EXPECT(minimize != maximize);
    EXPECT(maximize != restore);
    EXPECT(restore != close);
    for (auto const& image : { minimize, maximize, restore, close })
        EXPECT(!has_green_pixel(image));

    // The first icon fills the top left quarter of its canvas, which is in the middle of the circle at the button's end.
    auto device_pixel_ratio = minimize.devicePixelRatio();
    auto pixel = [&](int x, int y) { return minimize.pixelColor(static_cast<int>(x * device_pixel_ratio), static_cast<int>(y * device_pixel_ratio)); };
    QWidget window;
    auto const& chrome = Theme::chrome(window);
    auto is_inactive = ChromeStyle::window_activity(window) == ChromeStyle::WindowActivity::Inactive;
    EXPECT_EQ(pixel(12, 13), is_inactive ? chrome.muted : chrome.icon);
    EXPECT(pixel(12, 13) != pixel(24, 25));
    EXPECT_EQ(pixel(24, 13), pixel(24, 25));
    EXPECT_EQ(pixel(12, 25), pixel(24, 25));
}

TEST_CASE(round_buttons_keep_their_own_glyphs_unless_the_icon_theme_has_every_icon)
{
    auto own_minimize = draw_button(ControlButton::Minimize);
    auto own_close = draw_button(ControlButton::Close);

    // Qt would show the full-color close icon in place of the symbolic one.
    TestIconTheme theme({ "window-minimize-symbolic", "window-maximize-symbolic", "window-restore-symbolic", "window-close" });
    EXPECT_EQ(draw_button(ControlButton::Minimize), own_minimize);
    EXPECT_EQ(draw_button(ControlButton::Close), own_close);
}

TEST_CASE(buttons_keep_their_size_in_the_toolbar)
{
    // The toolbar's style sheet gives its tool buttons a minimum size that is smaller than the window controls.
    QWidget container;
    auto* toolbar = new QWidget(&container);
    toolbar->setObjectName("LadybirdNavigationToolbar");
    auto* layout = new QVBoxLayout(toolbar);
    layout->setContentsMargins(0, 0, 0, 0);

    auto controls = Ladybird::create_window_control_buttons(*toolbar, "LadybirdToolbarWindowControls", ICON_SIZE, BUTTON_SIZE);
    // NB: The desktop decides which buttons are shown, their order and their shape. Use the same ones on every desktop.
    for (auto* button : { controls.minimize, controls.maximize, controls.close }) {
        controls.container->layout()->addWidget(button);
        button->show();
        button->set_round(false);
        button->setFixedSize(BUTTON_SIZE);
    }
    controls.container->layout()->setContentsMargins(0, 0, 0, 0);
    layout->addWidget(controls.container, 0, Qt::AlignRight | Qt::AlignVCenter);

    auto expect_button_size = [&](QSize size) {
        toolbar->resize(200, size.height());
        container.show();
        // The layouts follow a change of size once their layout requests arrive.
        QApplication::sendPostedEvents();
        EXPECT(controls.container->size() == QSize(3 * size.width(), size.height()));
        EXPECT(controls.close->size() == size);
        EXPECT(controls.close->mapTo(toolbar, QPoint(size.width(), 0)) == QPoint(200, 0));
    };

    // NB: The toolbar is only styled after its buttons are created.
    container.setStyleSheet(ChromeStyle::toolbar_container_style_sheet(container.palette()));
    expect_button_size(BUTTON_SIZE);

    Ladybird::set_window_control_button_size(*controls.container, { 40, 40 });
    expect_button_size({ 40, 40 });
}

TEST_CASE(the_maximize_button_of_a_maximized_window_offers_to_restore_it)
{
    TestIconTheme theme({});
    EXPECT(draw_button(ControlButton::Maximize) != draw_button(ControlButton::Maximize, true));
}
