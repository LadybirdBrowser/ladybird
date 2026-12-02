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
u32 capture_native_stack(void* context);
#if !defined(AK_OS_WINDOWS)
size_t continue_backtrace_past_generated_code(ReadonlySpan<AK::AssertionBacktraceFrame>);
#endif

void set_executable(CrashReportData::BinaryID const&);
void install_assertion_callbacks();
bool begin_crash();
bool crash_has_begun();
void record_crash(i32 signal, i32 code, void* context, char const* sandbox_violation);

}
