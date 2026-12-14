/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AssertionFailure.h>
#include <LibCore/CrashReportData.h>

namespace Core::CrashHandler {

bool write_record(void const* data, size_t size, u64 offset);
CrashReportData::ReportFrame frame_for_address(FlatPtr address);
#if defined(AK_OS_WINDOWS)
using NativeContext = void;
#else
struct NativeContext;
void record_signal_context(NativeContext const&);
size_t continue_backtrace_past_generated_code(ReadonlySpan<AK::AssertionBacktraceFrame>);
#endif
u32 capture_native_stack(NativeContext* context);

void set_executable(CrashReportData::BinaryID const&);
void install_assertion_callbacks();
bool begin_crash();
bool crash_has_begun();
void record_crash(i32 signal, i32 code, NativeContext* context, char const* sandbox_violation);

}
