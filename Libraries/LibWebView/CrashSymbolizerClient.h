/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/CrashReportData.h>
#include <LibWebView/Export.h>

namespace WebView {

struct CrashSymbolizerRequest {
    StringView path;
    Core::CrashReportData::BinaryID binary;
    u64 address { 0 };
};

// The crash report waits this long for the symbolizer to name its frames, as it saves the report synchronously.
constexpr AK::Duration crash_symbolizer_timeout = AK::Duration::from_seconds(5);

// Runs the CrashSymbolizer helper once, and returns what it named each frame by, which is to be sanitized like any text
// from a helper. A symbolizer that fails or does not finish in time leaves the rest of the frames without names.
WEBVIEW_API Vector<Optional<ByteString>> name_frames_with_symbolizer(ReadonlySpan<CrashSymbolizerRequest>, AK::Duration timeout = crash_symbolizer_timeout);

}
