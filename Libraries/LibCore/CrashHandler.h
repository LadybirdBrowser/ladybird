/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>

#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
#endif

namespace Core::CrashHandler {

// Install before sandboxing. The caller owns the handle and must keep it
// open for the process lifetime. Only bounded native diagnostics and assertion text are written.
CORE_API ErrorOr<void> initialize(Handle const&);
#if !defined(AK_OS_WINDOWS)
CORE_API ErrorOr<void> initialize(int fd);
#endif

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
CORE_API void record_vulkan_device(StringView);
CORE_API void record_webgl_device(StringView render_node, StringView renderer);
#endif

// Says more about an error that main is about to return than the error itself can, such as names known only at runtime.
// The report gives it after the error. Only the last detail is kept, and only for an error returned from main.
CORE_API void set_main_error_detail(StringView);

// The callback runs on the thread that crashes, so it may only do what a signal handler may. On Windows, it also runs at
// a Rust panic, which may still turn out to be caught.
CORE_API void set_callback_on_crash(void (*)());

// Call after loading libraries late, such as drivers and dlopen'd codecs, so that their frames are attributed to them.
CORE_API void refresh_loaded_images();

#if defined(AK_OS_WINDOWS)
constexpr int abort_exit_code = 3;
#else
[[noreturn]] CORE_API void handle_fatal_signal(int signal, siginfo_t*, void* context);
// For a SIGSYS from the sandbox: The report carries the sandbox's description of the refused call, as the reason.
[[noreturn]] CORE_API void handle_sandbox_violation(siginfo_t*, void* context, char const* description);
#endif

}
