/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "BrowserTest.h"
#include <LibTest/TestCase.h>

#include <QCursor>
#include <QPixmap>

#import <AppKit/AppKit.h>

void Test::check_vertical_text_cursor(QCursor const& cursor)
{
    auto* system_cursor = NSCursor.IBeamCursorForVerticalLayout;
    auto size = system_cursor.image.size;
    auto hotspot = system_cursor.hotSpot;
    auto pixmap = cursor.pixmap();
    EXPECT(pixmap.size() == (QSizeF(size.width, size.height) * pixmap.devicePixelRatio()).toSize());
    EXPECT(cursor.hotSpot() == QPointF(hotspot.x, hotspot.y).toPoint());
}
