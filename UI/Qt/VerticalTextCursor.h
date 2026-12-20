/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <QCursor>

namespace Ladybird {

QCursor draw_vertical_text_cursor(qreal device_pixel_ratio, bool is_x11);

#ifdef AK_OS_MACOS
Optional<QCursor> system_vertical_text_cursor(qreal device_pixel_ratio);
#elif defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
Optional<QCursor> system_vertical_text_cursor(qreal device_pixel_ratio, bool is_x11, int size);
#endif

}
