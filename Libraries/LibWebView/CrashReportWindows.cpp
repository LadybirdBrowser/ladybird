/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/CrashReport.h>

namespace WebView {

void CrashReport::symbolicate_frame(Core::CrashReportData::ReportFrame&)
{
}

bool CrashReport::is_supported()
{
    return true;
}

}
