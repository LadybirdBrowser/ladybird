/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AssertionFailure.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/CrashHandlerPlatform.h>

namespace Core::CrashHandler {

using namespace CrashReportData;

static BinaryID s_executable;
static int s_crashing;
static int s_assertion_state;
static Assertion s_assertion;
static int s_backtrace_state;
static u32 s_backtrace_frame_count;
static u32 s_backtrace_generation;
static thread_local bool s_owns_assertion;
static thread_local u32 s_captured_backtrace_generation;
static thread_local bool s_writing_backtrace;
static ReportHeader s_crash_header;
static Array<char, 512> s_main_error_detail;
static size_t s_main_error_detail_length;
static bool s_main_error_detail_truncated;
static void (*s_callback_on_crash)();
static constexpr int provisional_header_state = 3;

void set_executable(BinaryID const& executable)
{
    s_executable = executable;
}

static void capture_assertion(AK::AssertionFailureKind kind, char const* message)
{
    s_owns_assertion = false;
    // Keep the first fatal assertion, including when reporting recursively fails.
    int expected = 0;
    while (!__atomic_compare_exchange_n(&s_assertion_state, &expected, 1, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
        if (expected != provisional_header_state)
            return;
        expected = 0;
    }

    s_owns_assertion = true;
    if (kind == AK::AssertionFailureKind::MainReturnedError && s_main_error_detail_length > 0) {
        Array<char, sizeof(Assertion::message) + 1> combined {};
        size_t length = 0;
        bool dropped_text = s_main_error_detail_truncated;
        auto append = [&](StringView text) {
            for (auto ch : text) {
                if (length + 1 == combined.size()) {
                    dropped_text = true;
                    break;
                }
                combined[length++] = ch;
            }
        };
        append({ message, __builtin_strlen(message) });
        append(" ("sv);
        append({ s_main_error_detail.data(), s_main_error_detail_length });
        append(")"sv);
        s_assertion = sanitize_assertion(kind, combined.data());
        if (dropped_text)
            s_assertion.truncated = 1;
    } else {
        s_assertion = sanitize_assertion(kind, message);
    }

    // Persist before stderr formatting and symbolization, which may themselves
    // crash or fail. Publish the immutable record to the signal handler last.
    ReportHeader header;
    header.executable = s_executable;
    header.assertion = s_assertion;
    write_record(&header, sizeof(header), 0);
    __atomic_store_n(&s_assertion_state, 2, __ATOMIC_RELEASE);
}

#if defined(AK_OS_WINDOWS)
static thread_local bool s_writing_provisional_header;

static void write_provisional_rust_panic_header(char const* message, u32 frame_count)
{
    int expected = 0;
    if (!__atomic_compare_exchange_n(&s_assertion_state, &expected, provisional_header_state, false, __ATOMIC_SEQ_CST, __ATOMIC_RELAXED))
        return;
    s_writing_provisional_header = true;
    if (!crash_has_begun()) {
        ReportHeader header;
        header.executable = s_executable;
        header.assertion = sanitize_assertion(AK::AssertionFailureKind::RustPanic, message);
        header.frame_count = frame_count;
        write_record(&header, sizeof(header), 0);
    }
    s_writing_provisional_header = false;
    __atomic_store_n(&s_assertion_state, 0, __ATOMIC_RELEASE);
}

static void capture_rust_panic(char const* message)
{
    write_provisional_rust_panic_header(message, 0);
    // An abort that ends the panic doesn't get to record_crash().
    if (s_callback_on_crash)
        s_callback_on_crash();
}
#endif

static void capture_assertion_backtrace(ReadonlySpan<AK::AssertionBacktraceFrame> frames)
{
    // Without an assertion of its own, a thread captures the backtrace of a Rust panic that may still turn out to be
    // caught. That backtrace stays provisional (state 3) and gives way to any later one.
    bool provisional = !s_owns_assertion;
    if (frames.is_empty() || (provisional && !AK::current_rust_panic_message()))
        return;
    int expected = 0;
    if (!__atomic_compare_exchange_n(&s_backtrace_state, &expected, 1, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
        expected = 3;
        if (!__atomic_compare_exchange_n(&s_backtrace_state, &expected, 1, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED))
            return;
    }
    s_writing_backtrace = true;
    auto count = min(frames.size(), maximum_frames);
    for (size_t i = 0; i < count; ++i) {
        auto frame = frame_for_address(frames[i].address);
        if (frame.binary.size)
            describe_backtrace_frame(frame, frames[i]);
        if (!write_record(&frame, sizeof(frame), sizeof(ReportHeader) + i * sizeof(frame))) {
            __atomic_store_n(&s_backtrace_state, 0, __ATOMIC_RELEASE);
            s_writing_backtrace = false;
            return;
        }
    }
#if defined(AK_OS_WINDOWS)
    // Windows unwinds with function tables, and has no walk of frame pointers to continue a backtrace with.
    s_backtrace_frame_count = count;
#else
    s_backtrace_frame_count = continue_backtrace_past_generated_code(frames.trim(count));
#endif
    if (provisional) {
        s_captured_backtrace_generation = __atomic_add_fetch(&s_backtrace_generation, 1, __ATOMIC_RELAXED);
#if defined(AK_OS_WINDOWS)
        write_provisional_rust_panic_header(AK::current_rust_panic_message(), s_backtrace_frame_count);
#endif
        __atomic_store_n(&s_backtrace_state, 3, __ATOMIC_RELEASE);
        s_writing_backtrace = false;
        return;
    }
    write_record(&s_backtrace_frame_count, sizeof(s_backtrace_frame_count), offsetof(ReportHeader, frame_count));
    // Only publish a complete trace. Signal capture remains available if resolution fails.
    __atomic_store_n(&s_backtrace_state, 2, __ATOMIC_RELEASE);
    s_writing_backtrace = false;
}

void set_callback_on_crash(void (*callback)())
{
    s_callback_on_crash = callback;
}

void set_main_error_detail(StringView detail)
{
    s_main_error_detail_length = min(detail.length(), s_main_error_detail.size());
    s_main_error_detail_truncated = detail.length() > s_main_error_detail.size();
    for (size_t i = 0; i < s_main_error_detail_length; ++i)
        s_main_error_detail[i] = detail[i];
}

void install_assertion_callbacks()
{
    AK::set_assertion_failure_callback(capture_assertion);
    AK::set_assertion_backtrace_callback(capture_assertion_backtrace);
#if defined(AK_OS_WINDOWS)
    AK::set_rust_panic_callback(capture_rust_panic);
#endif
}

bool begin_crash()
{
    return !__atomic_exchange_n(&s_crashing, 1, __ATOMIC_SEQ_CST);
}

bool crash_has_begun()
{
    return __atomic_load_n(&s_crashing, __ATOMIC_SEQ_CST);
}

void record_crash(i32 signal, i32 code, NativeContext* context, char const* sandbox_violation)
{
#if defined(AK_OS_WINDOWS)
    while (!s_writing_provisional_header && __atomic_load_n(&s_assertion_state, __ATOMIC_SEQ_CST) == provisional_header_state) {
    }
#endif
    auto& header = s_crash_header;
    header.signal = signal;
    header.code = code;
    header.executable = s_executable;
    // NB: A completed assertion comes first, since the frames below are its backtrace when it has one.
    if (__atomic_load_n(&s_assertion_state, __ATOMIC_ACQUIRE) == 2)
        header.assertion = s_assertion;
    else if (sandbox_violation)
        header.assertion = sanitize_sandbox_violation(sandbox_violation);
    else if (auto const* message = AK::current_rust_panic_message())
        header.assertion = sanitize_assertion(AK::AssertionFailureKind::RustPanic, message);
    // Persist the reason first, even if unwinding is impossible or interrupted.
    write_record(&header, sizeof(header), 0);
    if (s_callback_on_crash)
        s_callback_on_crash();

#if !defined(AK_OS_WINDOWS)
    record_signal_context(*context);
#endif

    // Claim the backtrace, so that no capture on another thread replaces its frames while this handler reads them or
    // writes its own. A provisional backtrace only describes this crash if this thread captured it and is still
    // panicking. While another thread writes a backtrace, leave the frames out instead of writing over them; if this
    // thread crashed while writing one, nothing else writes, so capture the native stack.
    auto backtrace_state = __atomic_load_n(&s_backtrace_state, __ATOMIC_ACQUIRE);
    while (backtrace_state == 0 || backtrace_state == 3) {
        if (__atomic_compare_exchange_n(&s_backtrace_state, &backtrace_state, 2, false, __ATOMIC_ACQ_REL,
                __ATOMIC_ACQUIRE))
            break;
    }
    auto owns_provisional_backtrace = backtrace_state == 3 && AK::current_rust_panic_message()
        && s_captured_backtrace_generation == __atomic_load_n(&s_backtrace_generation, __ATOMIC_RELAXED);
    u32 frame_count = 0;
    if (backtrace_state == 2 || owns_provisional_backtrace)
        frame_count = s_backtrace_frame_count;
    else if (backtrace_state != 1 || s_writing_backtrace)
        frame_count = capture_native_stack(context);
    write_record(&frame_count, sizeof(frame_count), offsetof(ReportHeader, frame_count));
}

}
