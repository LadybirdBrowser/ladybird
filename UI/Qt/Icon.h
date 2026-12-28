/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <LibGfx/Forward.h>
#include <UI/Qt/ChromeStyle.h>

#include <QColor>
#include <QIcon>
#include <QImage>
#include <QPixmap>
#include <QSize>
#include <QString>

class QBrush;
class QPainter;
class QPalette;
class QRectF;

namespace Ladybird {

enum class ChromeIcon {
    Back,
    Forward,
    Reload,
    Stop,
    Home,
    NewTab,
    AllTabs,
    Bookmarks,
    Close,
    TabClose,
    Star,
    StarFilled,
    Search,
    Globe,
    Folder,
    Download,
    Volume,
    VolumeMuted,
    ChevronUp,
    ChevronDown,
    DoubleChevronRight,
    ContentBlocking,
    Moon,
    SiteSettings,
    Microphone,
    Camera,
    Display,
    Location,
    Notifications,
    Person,
    Passkey,
    SecurityKey,
    CheckCircle,
    Document,
    Network,
    Compositor,
    Hub,
    Image,
    Warning,
    Pause,
    Feedback,
    Extensions,
    ExternalLink,
    ZoomOut,
    Sidebar,
    SidebarRight,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    WindowClose,
};

constexpr inline auto ICON_DEVICE_PIXEL_RATIOS = to_array({ 1, 2, 3 });
// Chrome icons are drawn on a canvas of this size.
constexpr inline int CHROME_ICON_CANVAS_SIZE = 16;
// The toolbar's buttons show their icons larger than the controls inside the address field.
constexpr inline int TOOLBAR_ICON_SIZE = 18;

QIcon load_icon_from_uri(StringView);
// An image with its own copy of the pixels of the bitmap, or a null image for a bitmap of no format that Qt has.
QImage image_from_bitmap(Gfx::Bitmap const&);
QPixmap favicon_with_rounded_corners(QPixmap const&);
QIcon favicon_from_png(ReadonlyBytes, int logical_size);
QIcon favicon_in_color(QIcon const&, QColor const&);
// A symbolic icon of the desktop's icon theme in one color, or a null icon if the theme lacks it.
QIcon theme_icon_in_color(QString const& name, QColor const&);
QIcon create_chrome_icon(ChromeIcon, QPalette const&, ChromeStyle::WindowActivity = ChromeStyle::WindowActivity::Active, int logical_size = CHROME_ICON_CANVAS_SIZE);
// The site settings icon with its two knobs moved toward each other's place, by a travel from 0 to 1.
QIcon create_site_settings_icon(QPalette const&, qreal knob_travel);
// The reload icon partway through turning into the stop icon, by a progress from 0 to 1.
QIcon create_reload_to_stop_icon(QPalette const&, ChromeStyle::WindowActivity, qreal progress, int logical_size);
// The translate button's icon, in the accent color once the page is translated.
QIcon create_translate_icon(QPalette const&, bool page_is_translated);
// The icon in one color, whatever its state.
QIcon create_chrome_icon(ChromeIcon, QColor const&);
QPixmap create_chrome_icon_pixmap(ChromeIcon, QColor, qreal device_pixel_ratio);

QSize physical_size_for_device_pixel_ratio(QSize size, qreal device_pixel_ratio);

// Fills Ladybird's logomark, centered in the given rect.
void paint_logomark(QPainter&, QRectF const&, QBrush const&);

}
