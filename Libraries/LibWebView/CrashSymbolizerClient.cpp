/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Enumerate.h>
#include <AK/Hex.h>
#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/CrashSymbolizerClient.h>
#include <LibWebView/Process.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>
#include <unistd.h>

namespace WebView {

static constexpr size_t maximum_output_size = 256 * KiB;

static ErrorOr<Core::Process> spawn_symbolizer(Core::Handle const& input, Core::Handle const& output)
{
    Core::ProcessSpawnOptions options { .name = "ladybird-symbolizer"sv };
    options.die_with_parent = true;
    options.new_process_group = true;
    // The symbolizer needs nothing of the environment but what every helper is given.
    options.environment = Process::helper_process_environment(ProcessType::ImageDecoder);
    options.standard_input = Core::StandardStream::handle(input);
    options.standard_output = Core::StandardStream::handle(output);

    Application::HelperProcessPaths candidates;
    if (Application::is_initialized())
        candidates = TRY(Application::the().helper_process_paths(options.name));
    else
        candidates.paths = TRY(get_paths_for_helper_process(options.name));

    auto last_error = Error::from_string_literal("The CrashSymbolizer helper was not found");
    for (auto [i, path] : enumerate(candidates.paths)) {
        auto executable_fd = candidates.executable_fd_for(i);
        if (!executable_fd.has_value() && !FileSystem::exists(path))
            continue;
        options.executable_fd = executable_fd;
        options.executable = path;
        auto process = Core::Process::spawn(options);
        if (!process.is_error())
            return process.release_value();
        last_error = process.release_error();
    }
    return last_error;
}

static ErrorOr<Core::Handle> create_request_file(ReadonlySpan<CrashSymbolizerRequest> requests)
{
    StringBuilder builder;
    for (auto const& request : requests)
        builder.appendff("{} {:x} {}\n", encode_hex(request.binary.bytes.span().trim(request.binary.size)), request.address, request.path);
    auto text = builder.string_view();

    auto file = Core::Handle::adopt(TRY(Core::System::anon_create(text.length(), O_CLOEXEC)));
    // Writing at offsets leaves the file at its start, where the symbolizer reads from.
    size_t written = 0;
    while (written < text.length()) {
        auto result = pwrite(file.fd(), text.characters_without_null_termination() + written, text.length() - written, written);
        if (result < 0 && errno == EINTR)
            continue;
        if (result <= 0)
            return Error::from_errno(result < 0 ? errno : EIO);
        written += result;
    }
    return file;
}

static ByteBuffer read_output(Core::Handle const& output, MonotonicTime deadline)
{
    ByteBuffer text;
    Array<u8, 4 * KiB> buffer;
    for (;;) {
        auto remaining = deadline - MonotonicTime::now();
        if (remaining <= AK::Duration::zero())
            break;
        pollfd descriptor { .fd = output.fd(), .events = POLLIN, .revents = 0 };
        auto ready = Core::System::poll({ &descriptor, 1 }, max<i64>(1, remaining.to_milliseconds()));
        if (ready.is_error() && ready.error().code() == EINTR)
            continue;
        if (ready.is_error() || ready.value() == 0)
            break;
        auto read = Core::System::read(output.fd(), buffer);
        if (read.is_error() && read.error().code() == EINTR)
            continue;
        if (read.is_error() || read.value() == 0 || text.size() + read.value() > maximum_output_size)
            break;
        text.append(buffer.data(), read.value());
    }
    return text;
}

Vector<Optional<ByteString>> name_frames_with_symbolizer(ReadonlySpan<CrashSymbolizerRequest> requests, AK::Duration timeout)
{
    Vector<Optional<ByteString>> names;
    names.resize(requests.size());
    if (requests.is_empty())
        return names;

    auto deadline = MonotonicTime::now() + timeout;
    auto input = create_request_file(requests);
    auto pipe = Core::System::pipe2(O_CLOEXEC);
    if (input.is_error() || pipe.is_error())
        return names;
    auto process = spawn_symbolizer(input.value(), pipe.value()[1]);
    pipe.value()[1].close();
    if (process.is_error()) {
        warnln("Could not launch the crash symbolizer: {}", process.error());
        return names;
    }

    auto output = read_output(pipe.value()[0], deadline);
    // A symbolizer that has not exited by now is not going to name any more frames. It leads its own process group, which
    // also holds anything it could have started.
    auto pid = process.value().pid();
    (void)Core::System::kill(-pid, SIGKILL);
    // A process in an uninterruptible wait only dies once the wait ends, which the browser does not wait for. The
    // ProcessMonitor reaps it then, along with every other child.
    auto reap_deadline = MonotonicTime::now() + AK::Duration::from_seconds(1);
    while (waitpid(pid, nullptr, WNOHANG) == 0 && MonotonicTime::now() < reap_deadline)
        usleep(10'000);

    // Only lines that the symbolizer finished count.
    StringView text { output.bytes() };
    for (auto& name : names) {
        auto line_end = text.find('\n');
        if (!line_end.has_value())
            break;
        if (line_end.value() > 0)
            name = text.substring_view(0, line_end.value());
        text = text.substring_view(line_end.value() + 1);
    }
    return names;
}

}
