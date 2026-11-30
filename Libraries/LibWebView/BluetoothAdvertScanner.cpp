/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <LibWebView/BluetoothAdvertScanner.h>

namespace WebView {

#if !defined(AK_OS_MACOS)
// FIXME: Scan with BlueZ on Linux, and with the Windows Runtime on Windows.
bool BluetoothAdvertScanner::is_supported()
{
    return false;
}

OwnPtr<BluetoothAdvertScanner> BluetoothAdvertScanner::create()
{
    return {};
}
#endif

}
