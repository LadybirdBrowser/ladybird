/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/VerticalTextCursor.h>

#include <QImage>
#include <QPixmap>

#import <AppKit/AppKit.h>

namespace Ladybird {

Optional<QCursor> system_vertical_text_cursor(qreal device_pixel_ratio)
{
    auto* cursor = NSCursor.IBeamCursorForVerticalLayout;
    auto* image = cursor.image;
    auto size = (QSizeF::fromCGSize(image.size) * device_pixel_ratio).toSize();
    QImage bitmap { size, QImage::Format_RGBA8888_Premultiplied };
    if (bitmap.isNull())
        return {};

    bitmap.fill(Qt::transparent);
    auto* pixels = bitmap.bits();
    auto* representation = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:&pixels
                                                                   pixelsWide:size.width()
                                                                   pixelsHigh:size.height()
                                                                bitsPerSample:8
                                                              samplesPerPixel:4
                                                                     hasAlpha:YES
                                                                     isPlanar:NO
                                                               colorSpaceName:NSCalibratedRGBColorSpace
                                                                  bytesPerRow:bitmap.bytesPerLine()
                                                                 bitsPerPixel:32];
    representation.size = image.size;
    auto* context = [NSGraphicsContext graphicsContextWithBitmapImageRep:representation];
    if (!context)
        return {};

    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = context;
    [image drawInRect:NSMakeRect(0, 0, image.size.width, image.size.height)];
    [NSGraphicsContext restoreGraphicsState];

    auto pixmap = QPixmap::fromImage(move(bitmap));
    pixmap.setDevicePixelRatio(device_pixel_ratio);
    return QCursor { pixmap, qRound(cursor.hotSpot.x), qRound(cursor.hotSpot.y) };
}

}
