/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibWebView/DisplayCaptureManager.h>

namespace Ladybird {

// A monitor or a window that the browser's own picker offers to share, which Hub is answered with as it is once the
// user chooses it.
using DisplaySource = WebView::DisplayCaptureChoice;

// The monitors and then the windows that the user may share, of the kinds that the options offer, which is none on a
// platform whose ScreenCaptureServer has the user select in the system's picker instead. Windows that belong to another
// window, such as the browser's own popups and its picker, are left out.
Vector<DisplaySource> list_display_sources(ScreenCapture::SelectionOptions);

}
