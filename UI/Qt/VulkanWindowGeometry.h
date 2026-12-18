/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <QSize>

namespace Ladybird {

inline QSize swap_chain_size_in_view_pixels(QSize size, double window_ratio, double view_ratio)
{
    return size * (view_ratio / window_ratio);
}

inline int right_overlay_start(int window_width, int inset, double window_ratio, int target_width)
{
    if (inset <= 0)
        return target_width;
    return qBound(0, qRound((window_width - inset) * window_ratio), target_width);
}

}
