/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <UI/Qt/VerticalTextCursor.h>

#include <QGuiApplication>
#include <QImage>
#include <QLibrary>
#include <QPixmap>

namespace Ladybird {

Optional<QCursor> system_vertical_text_cursor(qreal device_pixel_ratio, bool is_x11, int size)
{
    struct XcursorImage {
        quint32 version;
        quint32 size;
        quint32 width;
        quint32 height;
        quint32 xhot;
        quint32 yhot;
        quint32 delay;
        quint32* pixels;
    };
    QLibrary library("Xcursor", 1);
    auto load_image = reinterpret_cast<XcursorImage* (*)(char const*, char const*, int)>(library.resolve("XcursorLibraryLoadImage"));
    auto destroy_image = reinterpret_cast<void (*)(XcursorImage*)>(library.resolve("XcursorImageDestroy"));
    if (!load_image || !destroy_image)
        return {};

    auto theme = qgetenv("XCURSOR_THEME");
#if QT_CONFIG(xcb)
    auto* x11 = is_x11 ? qGuiApp->nativeInterface<QNativeInterface::QX11Application>() : nullptr;
    if (auto* display = x11 ? x11->display() : nullptr) {
        auto default_size = reinterpret_cast<int (*)(Display*)>(library.resolve("XcursorGetDefaultSize"));
        if (size <= 0 && default_size)
            size = default_size(display);
        auto display_theme = reinterpret_cast<char* (*)(Display*)>(library.resolve("XcursorGetTheme"));
        if (auto* name = display_theme ? display_theme(display) : nullptr)
            theme = name;
    }
#endif
    auto scale = is_x11 ? 1 : device_pixel_ratio;
    auto pixel_size = qRound((size > 0 ? size : 24) * scale);
    for (auto* name : { "vertical-text", "vertical_text" }) {
        auto* image = load_image(name, theme.isEmpty() ? nullptr : theme.constData(), pixel_size);
        if (!image)
            continue;
        ScopeGuard release_image = [&] { destroy_image(image); };
        QImage bitmap { reinterpret_cast<uchar*>(image->pixels), static_cast<int>(image->width), static_cast<int>(image->height), QImage::Format_ARGB32_Premultiplied };
        auto pixmap = QPixmap::fromImage(bitmap.copy());
        if (pixmap.isNull())
            continue;
        pixmap.setDevicePixelRatio(device_pixel_ratio);
        return QCursor { pixmap, qRound(image->xhot / scale), qRound(image->yhot / scale) };
    }
    return {};
}

}
