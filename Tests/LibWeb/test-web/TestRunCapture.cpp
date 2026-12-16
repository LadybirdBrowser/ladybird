/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestRunCapture.h"
#include "Application.h"
#include "TestWeb.h"
#include "TestWebView.h"

#include <AK/GenericShorthands.h>
#include <AK/LexicalPath.h>
#include <LibCore/System.h>
#include <LibWebCommon/WebView/Utilities.h>

#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
#    include <sys/wait.h>
#else
#    include <AK/Windows.h>
#endif

namespace TestWeb {

static ByteString format_elapsed_time(UnixDateTime run_start_time);
static ByteString format_exit_status(Optional<int> exit_status);
static bool is_crash_of_worker(WebView::ProcessType, Optional<int> exit_status);
static bool is_crash_of_media_helper(WebView::ProcessType, Optional<int> exit_status);
static void setup_capture_notifier(RefPtr<Core::Notifier>& notifier, Core::File& file, bool drain_available, Function<void(StringView)> on_output);
static bool drain_capture_output(Core::File& file, bool drain_available, Function<void(StringView)> const& on_output);

// Best-effort tee of a captured message to an original stdout/stderr.
void TestRunCapture::tee(TeeStream stream, StringView message)
{
    auto file_or_error = [&]() -> ErrorOr<NonnullOwnPtr<Core::File>> {
        if (stream == TeeStream::StandardOutput)
            return Core::File::standard_output();
#if !defined(AK_OS_WINDOWS)
        if (m_stderr_capture.original_fd.has_value())
            return Core::File::adopt_fd(*m_stderr_capture.original_fd, Core::File::OpenMode::Write, Core::File::ShouldCloseFileDescriptor::No);
#endif
        return Core::File::standard_error();
    }();
    if (file_or_error.is_error())
        return;
    (void)file_or_error.value()->write_until_depleted(message.bytes());
}

TestRunCapture::TestRunCapture()
    : m_run_started_at(UnixDateTime::now())
{
    ByteString helper_logs_path = LexicalPath::join(Application::the().results_directory, "helper-process-logs.html"sv).string();
    m_helper_output = CaptureFile { move(helper_logs_path) };

    auto& process_manager = WebView::Application::process_manager();
    process_manager.on_process_added = [this](WebView::Process& process) {
        setup_output_capture_for_helper_process(process);
    };
    m_previous_on_process_exited = move(process_manager.on_process_exited);
    process_manager.on_process_exited = [this](WebView::Process&& process, Optional<int> exit_status) {
        consume_view_capture(process);
        consume_helper_capture(process);
        log_helper_message(
            { process.type(), process.pid() },
            TeeStream::StandardError,
            ByteString::formatted("test-web: process exited: {}\n", format_exit_status(exit_status)));
        if (is_crash_of_worker(process.type(), exit_status))
            ++m_crashed_worker_count;
        if (is_crash_of_media_helper(process.type(), exit_status))
            ++m_crashed_media_helper_count;
        m_previous_on_process_exited(move(process), exit_status);
    };

    process_manager.for_each_process([this](WebView::Process& process) {
        setup_output_capture_for_helper_process(process);
    });

#ifndef AK_OS_WINDOWS
    auto dup_stderr_fd = MUST(Core::System::dup(STDERR_FILENO));
    auto pipe_fds_ends = MUST(Core::System::pipe2(O_CLOEXEC));
    Array<int, 2> pipe_fds { pipe_fds_ends[0].release(), pipe_fds_ends[1].release() };
    auto read_fd = pipe_fds[0];
    auto write_fd = pipe_fds[1];
    auto current_flags = Core::System::fcntl(read_fd, F_GETFL);
    if (!current_flags.is_error())
        (void)Core::System::fcntl(read_fd, F_SETFL, current_flags.value() | O_NONBLOCK);

    (void)fflush(stderr);
    if (::dup2(write_fd, STDERR_FILENO) < 0) {
        MUST(Core::System::close(read_fd));
        MUST(Core::System::close(write_fd));
        MUST(Core::System::close(dup_stderr_fd));
        return;
    }
    MUST(Core::System::close(write_fd));

    m_stderr_capture.original_fd = dup_stderr_fd;
    m_stderr_capture.reader = MUST(Core::File::adopt_fd(read_fd, Core::File::OpenMode::Read));
    int browser_pid = Core::System::getpid();
    setup_capture_notifier(m_stderr_capture.notifier, *m_stderr_capture.reader, true, [this, browser_pid](StringView message) {
        log_helper_message({ WebView::ProcessType::Browser, browser_pid }, TeeStream::StandardError, message);
    });
#endif
}

TestRunCapture::~TestRunCapture()
{
    restore_stderr();
    WebView::Application::process_manager().on_process_added = {};
    WebView::Application::process_manager().on_process_exited = move(m_previous_on_process_exited);
}

TestRunCapture::ViewOutputCapture* TestRunCapture::output_capture_for_view(TestWebView const& view)
{
    auto capture = m_test_output_captures.get(&view);
    if (!capture.has_value())
        return nullptr;
    return capture.value();
}

void TestRunCapture::log_helper_message(HelperOutputSource source, TeeStream tee_stream, StringView message)
{
    if (Application::the().verbosity >= Application::VERBOSITY_LEVEL_LOG_TEST_OUTPUT)
        tee(tee_stream, message);

    bool const should_append_header = !m_last_helper_source.has_value()
        || m_last_helper_source->type != source.type
        || m_last_helper_source->pid != source.pid;

    if (should_append_header) {
        if (m_last_helper_source.has_value())
            m_helper_output.write("\n"sv);

        auto elapsed_time = format_elapsed_time(m_run_started_at);
        ByteString header = ByteString::formatted("===== {} ({}) at {} =====\n", WebView::process_name_from_type(source.type), source.pid, elapsed_time);
        m_helper_output.write(header);
        m_last_helper_source = source;
    }

    m_helper_output.write(message);
}

static ByteString format_exit_status(Optional<int> exit_status)
{
    if (!exit_status.has_value())
        return "unknown status"sv;

#if defined(AK_OS_WINDOWS)
    return ByteString::formatted("status {}", *exit_status);
#else
    if (WIFEXITED(*exit_status))
        return ByteString::formatted("status {}", WEXITSTATUS(*exit_status));
    if (WIFSIGNALED(*exit_status))
        return ByteString::formatted("signal {}", WTERMSIG(*exit_status));
    if (WIFSTOPPED(*exit_status))
        return ByteString::formatted("stopped by signal {}", WSTOPSIG(*exit_status));
    return ByteString::formatted("raw wait status {}", *exit_status);
#endif
}

// NB: A worker runs on a thread of a WebContent process that can go down between tests, or be the process of a remote
//     frame or of nothing but shared workers, where no test would notice.
bool is_crash_of_worker(WebView::ProcessType type, Optional<int> exit_status)
{
#if defined(AK_OS_WINDOWS)
    (void)type;
    (void)exit_status;
    return false;
#else
    return type == WebView::ProcessType::WebContent && exit_status.has_value() && WIFEXITED(*exit_status)
        && WEXITSTATUS(*exit_status) > WebView::worker_thread_crash_exit_status;
#endif
}

// Media goes on with software decoding or a new MediaServer after one of these goes down, so a test may not notice.
bool is_crash_of_media_helper(WebView::ProcessType type, Optional<int> exit_status)
{
    if (!first_is_one_of(type, WebView::ProcessType::MediaServer, WebView::ProcessType::VideoDecoderServer))
        return false;
    if (!exit_status.has_value())
        return false;
#if defined(AK_OS_WINDOWS)
    // Core::Process::terminate() ends a process with exit code 1.
    return *exit_status != 0 && *exit_status != 1 && static_cast<u32>(*exit_status) != static_cast<u32>(STATUS_CONTROL_C_EXIT);
#else
    if (WIFEXITED(*exit_status))
        return WEXITSTATUS(*exit_status) != 0;
    // A process that was interrupted, asked to stop or killed did not crash.
    return WIFSIGNALED(*exit_status) && !first_is_one_of(WTERMSIG(*exit_status), SIGINT, SIGTERM, SIGKILL);
#endif
}

void TestRunCapture::setup_output_capture_for_view(TestWebView& view, ViewOutputCapture& view_capture)
{
    auto process = Application::the().find_process(view.web_content_pid());
    if (!process.has_value())
        return;

    auto& output_capture = process->output_capture();
    if (!output_capture.stdout_file && !output_capture.stderr_file)
        return;

    if (auto capture = m_helper_output_captures.take(process->pid()); capture.has_value()) {
        auto helper_capture = capture.release_value();
        if (helper_capture->stdout_notifier)
            helper_capture->stdout_notifier->close();
        if (helper_capture->stderr_notifier)
            helper_capture->stderr_notifier->close();
    }

    view_capture.web_content_pid = process->pid();

    if (output_capture.stdout_file) {
        setup_capture_notifier(view_capture.stdout_notifier, *output_capture.stdout_file, false, [this, &view_capture](StringView message) {
            if (Application::the().verbosity >= Application::VERBOSITY_LEVEL_LOG_TEST_OUTPUT)
                tee(TeeStream::StandardOutput, message);
            view_capture.output.write(message);
        });
    }

    if (output_capture.stderr_file) {
        setup_capture_notifier(view_capture.stderr_notifier, *output_capture.stderr_file, false, [this, &view_capture](StringView message) {
            if (Application::the().verbosity >= Application::VERBOSITY_LEVEL_LOG_TEST_OUTPUT)
                tee(TeeStream::StandardError, message);
            view_capture.output.write(message);
        });
    }
}

void TestRunCapture::begin_test_output_capture(TestWebView& view, Test const& test)
{
    destroy_view_capture_of(view);

    auto view_capture = make<ViewOutputCapture>();
    ByteString output_path = ByteString::formatted("{}.logs.html", LexicalPath::join(Application::the().results_directory, test.safe_relative_path).string());
    view_capture->output = CaptureFile { move(output_path) };

    setup_output_capture_for_view(view, *view_capture);
    m_test_output_captures.set(&view, move(view_capture));
}

void TestRunCapture::rebind_test_output_capture(TestWebView& view)
{
    auto* capture = output_capture_for_view(view);
    if (!capture)
        return;

    setup_output_capture_for_view(view, *capture);
}

void TestRunCapture::write_test_output(TestWebView const& view)
{
    auto* capture = output_capture_for_view(view);
    if (!capture)
        return;

    (void)capture->output.transfer_to_output_file();
    destroy_view_capture_of(view);
}

bool TestRunCapture::write_helper_process_output()
{
    restore_stderr();

    auto result = m_helper_output.transfer_to_output_file();
    if (result.is_error()) {
        warnln("Failed to write helper process logs: {}", result.error());
        return false;
    }
    return result.value();
}

void TestRunCapture::restore_stderr()
{
    if (!m_stderr_capture.original_fd.has_value() || !m_stderr_capture.reader)
        return;

    (void)fflush(stderr);
    int browser_pid = Core::System::getpid();
    (void)drain_capture_output(*m_stderr_capture.reader, true, [this, browser_pid](StringView message) {
        log_helper_message({ WebView::ProcessType::Browser, browser_pid }, TeeStream::StandardError, message);
    });
#ifndef AK_OS_WINDOWS
    auto original_stderr_fd = m_stderr_capture.original_fd.release_value();
    (void)::dup2(original_stderr_fd, STDERR_FILENO);
    MUST(Core::System::close(original_stderr_fd));
#else
    m_stderr_capture.original_fd.clear();
#endif

    if (m_stderr_capture.notifier)
        m_stderr_capture.notifier->close();
    m_stderr_capture.notifier = nullptr;
    m_stderr_capture.reader = nullptr;
}

void TestRunCapture::setup_output_capture_for_helper_process(WebView::Process& process)
{
    if (process.type() == WebView::ProcessType::Browser)
        return;

    auto const pid = process.pid();
    if (m_helper_output_captures.contains(pid))
        return;

    auto& output_capture = process.output_capture();
    if (!output_capture.stdout_file && !output_capture.stderr_file)
        return;

    auto helper_capture = make<HelperOutputCapture>();
    helper_capture->type = process.type();
    helper_capture->pid = pid;
    auto* helper_capture_ptr = helper_capture.ptr();

    if (output_capture.stdout_file) {
        setup_capture_notifier(helper_capture->stdout_notifier, *output_capture.stdout_file, false, [this, capture = helper_capture_ptr](StringView message) {
            log_helper_message({ capture->type, capture->pid }, TeeStream::StandardOutput, message);
        });
    }
    if (output_capture.stderr_file) {
        setup_capture_notifier(helper_capture->stderr_notifier, *output_capture.stderr_file, false, [this, capture = helper_capture_ptr](StringView message) {
            log_helper_message({ capture->type, capture->pid }, TeeStream::StandardError, message);
        });
    }

    m_helper_output_captures.set(pid, move(helper_capture));
}

static ByteString format_elapsed_time(UnixDateTime run_start_time)
{
    auto elapsed_milliseconds = AK::max((UnixDateTime::now() - run_start_time).to_milliseconds(), 0);
    i64 total_seconds = elapsed_milliseconds / 1000;
    i64 centiseconds = (elapsed_milliseconds / 10) % 100;
    i64 minutes = total_seconds / 60;
    i64 seconds = total_seconds % 60;
    if (minutes > 0)
        return ByteString::formatted("{}:{:02}.{:02}s", minutes, seconds, centiseconds);
    return ByteString::formatted("{}.{:02}s", seconds, centiseconds);
}

static void setup_capture_notifier(RefPtr<Core::Notifier>& notifier, Core::File& file, bool drain_available, Function<void(StringView)> on_output)
{
    notifier = Core::Notifier::construct(Core::Notifier::Kind::Pipe, file.handle(), Core::Notifier::Type::Read);
    auto* notifier_slot = &notifier;
    notifier->on_activation = [&file, drain_available, on_output = move(on_output), notifier_slot]() mutable {
        bool const reached_eof = drain_capture_output(file, drain_available, on_output);
        if (reached_eof && *notifier_slot)
            (*notifier_slot)->set_enabled(false);
    };
}

static bool drain_capture_output(Core::File& file, bool drain_available, Function<void(StringView)> const& on_output)
{
    for (;;) {
        char buffer[4096];
        auto nread = file.read_some(Bytes { buffer, sizeof(buffer) });
        if (nread.is_error())
            return false;

        if (!nread.value().is_empty()) {
            on_output(StringView { nread.value() });
            if (!drain_available)
                return false;

            continue;
        }

        return true;
    }
}

void TestRunCapture::consume_helper_capture(WebView::Process& process)
{
    auto capture = m_helper_output_captures.take(process.pid());
    if (!capture.has_value())
        return;

    auto helper_capture = capture.release_value();
    if (helper_capture->stdout_notifier)
        helper_capture->stdout_notifier->set_enabled(false);
    if (helper_capture->stderr_notifier)
        helper_capture->stderr_notifier->set_enabled(false);

    auto& output_capture = process.output_capture();
    if (output_capture.stdout_file) {
        (void)drain_capture_output(*output_capture.stdout_file, true, [this, type = helper_capture->type, pid = helper_capture->pid](StringView message) {
            log_helper_message({ type, pid }, TeeStream::StandardOutput, message);
        });
    }
    if (output_capture.stderr_file) {
        (void)drain_capture_output(*output_capture.stderr_file, true, [this, type = helper_capture->type, pid = helper_capture->pid](StringView message) {
            log_helper_message({ type, pid }, TeeStream::StandardError, message);
        });
    }
    if (helper_capture->stdout_notifier)
        helper_capture->stdout_notifier->close();
    if (helper_capture->stderr_notifier)
        helper_capture->stderr_notifier->close();
}

void TestRunCapture::consume_view_capture(WebView::Process& process)
{
    for (auto& entry : m_test_output_captures) {
        auto& view_capture = *entry.value;
        if (view_capture.web_content_pid != process.pid())
            continue;

        auto& output_capture = process.output_capture();
        if (view_capture.stdout_notifier)
            view_capture.stdout_notifier->set_enabled(false);
        if (view_capture.stderr_notifier)
            view_capture.stderr_notifier->set_enabled(false);
        if (output_capture.stdout_file) {
            (void)drain_capture_output(*output_capture.stdout_file, true, [&view_capture](StringView message) {
                view_capture.output.write(message);
            });
        }
        if (output_capture.stderr_file) {
            (void)drain_capture_output(*output_capture.stderr_file, true, [&view_capture](StringView message) {
                view_capture.output.write(message);
            });
        }
        if (view_capture.stdout_notifier)
            view_capture.stdout_notifier->close();
        if (view_capture.stderr_notifier)
            view_capture.stderr_notifier->close();
        view_capture.stdout_notifier = nullptr;
        view_capture.stderr_notifier = nullptr;
    }
}

void TestRunCapture::destroy_view_capture_of(TestWebView const& view)
{
    auto capture = m_test_output_captures.take(&view);
    if (!capture.has_value())
        return;

    auto view_capture = capture.release_value();
    if (view_capture->stdout_notifier)
        view_capture->stdout_notifier->close();
    if (view_capture->stderr_notifier)
        view_capture->stderr_notifier->close();
}

}
