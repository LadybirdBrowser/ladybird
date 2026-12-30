/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "CaptureFile.h"
#include "LineAssembler.h"
#ifndef AK_OS_WINDOWS
#    include "StderrCapture.h"
#endif

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <LibCore/File.h>
#include <LibCore/Notifier.h>
#include <LibWebView/Process.h>

namespace TestWeb {

class TestWebView;
struct Test;

class TestRunCapture {
public:
    TestRunCapture();
    ~TestRunCapture();

    void begin_test_output_capture(TestWebView&, Test const&);
    void rebind_test_output_capture(TestWebView&);
    void write_test_output(TestWebView const&);
    bool write_helper_process_output();

    // A worker's thread goes away when no test is looking at it any more, so the run as a whole fails if one crashes.
    size_t crashed_worker_count() const { return m_crashed_worker_count; }
    size_t crashed_media_helper_count() const { return m_crashed_media_helper_count; }

    TestRunCapture(TestRunCapture const&) = delete;
    TestRunCapture& operator=(TestRunCapture const&) = delete;

private:
    struct ViewOutputCapture {
        AK_ALLOC_WITH_KMALLOC;

        CaptureFile output;
        pid_t web_content_pid { -1 };
        RefPtr<Core::Notifier> stdout_notifier;
        RefPtr<Core::Notifier> stderr_notifier;
        LineAssembler stdout_lines;
        LineAssembler stderr_lines;
    };

    struct HelperOutputSource {
        WebView::ProcessType type;
        pid_t pid { 0 };
    };

    struct HelperOutputCapture {
        AK_ALLOC_WITH_KMALLOC;

        WebView::ProcessType type;
        pid_t pid { 0 };
        RefPtr<Core::Notifier> stdout_notifier;
        RefPtr<Core::Notifier> stderr_notifier;
        LineAssembler stdout_lines;
        LineAssembler stderr_lines;
    };

    enum class TeeStream : u8 {
        StandardOutput,
        StandardError,
    };

    ViewOutputCapture* output_capture_for_view(TestWebView const&);
    void tee(TeeStream, StringView);
    void log_helper_message(HelperOutputSource, TeeStream, LineAssembler&, StringView);
    void write_helper_output(HelperOutputSource, StringView);
    void finish_lines(HelperOutputCapture&);
    static void finish_lines(ViewOutputCapture&);
    void restore_stderr();
    void setup_output_capture_for_helper_process(WebView::Process&);
    void setup_output_capture_for_view(TestWebView&, ViewOutputCapture&);
    void consume_helper_capture(WebView::Process&);
    void consume_view_capture(WebView::Process&);
    void destroy_view_capture_of(TestWebView const& view);

    Function<void(WebView::Process&&, Optional<int> exit_status)> m_previous_on_process_exited;
    HashMap<TestWebView const*, NonnullOwnPtr<ViewOutputCapture>> m_test_output_captures;
    HashMap<pid_t, NonnullOwnPtr<HelperOutputCapture>> m_helper_output_captures;
    CaptureFile m_helper_output;
    size_t m_crashed_worker_count { 0 };
    size_t m_crashed_media_helper_count { 0 };
    Optional<HelperOutputSource> m_last_helper_source;
    UnixDateTime m_run_started_at;
#ifndef AK_OS_WINDOWS
    RefPtr<StderrCapture> m_stderr_capture;
    LineAssembler m_stderr_lines;
#endif
};

}
