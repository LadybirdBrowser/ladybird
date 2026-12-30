/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <UI/Qt/ScreenshotSelectionOverlay.h>

namespace Ladybird {

enum class PageWindowPresentation {
    Shown,
    Hidden,
    BackingStores,
};

struct PageOverlays {
    QWidget* until_first_frame { nullptr };
    QWidget* web_compat_report { nullptr };
    ScreenshotSelectionOverlay* screenshot_selection { nullptr };
    QWidget* screenshot_viewer { nullptr };

    Array<QWidget*, 4> widgets() const
    {
        return { until_first_frame, web_compat_report, screenshot_selection, screenshot_viewer };
    }

    PageWindowPresentation page_window_presentation() const
    {
        if (until_first_frame && !until_first_frame->isHidden())
            return PageWindowPresentation::BackingStores;
        if ((web_compat_report && !web_compat_report->isHidden())
            || (screenshot_selection && !screenshot_selection->isHidden() && !screenshot_selection->reveals_page())
            || (screenshot_viewer && !screenshot_viewer->isHidden()))
            return PageWindowPresentation::Hidden;
        return PageWindowPresentation::Shown;
    }
};

}
