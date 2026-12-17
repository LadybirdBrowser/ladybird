/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Enumerate.h>
#include <LibCore/File.h>
#include <LibCore/Notifier.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebView/Application.h>
#include <LibWebView/Process.h>
#include <LibWebView/SystemProbeClient.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace WebView {

static ErrorOr<Core::Process> spawn_probe(Optional<Gfx::GpuDeviceIdentity> const& presentation_device, Core::Handle const& output)
{
    Vector<ByteString> arguments;
    if (presentation_device.has_value()) {
        arguments.append("--gpu-device"sv);
        arguments.append(presentation_device->to_byte_string());
    }

    Core::ProcessSpawnOptions options { .name = "ladybird-probe"sv };
    options.arguments = arguments;
    options.standard_output = Core::StandardStream::handle(output);

    auto candidates = TRY(Application::the().helper_process_paths(options.name));
    auto last_error = Error::from_string_literal("The SystemProbe helper was not found");
    for (auto [i, path] : enumerate(candidates.paths)) {
        auto executable_fd = candidates.executable_fd_for(i);
        if (!executable_fd.has_value() && !FileSystem::exists(path))
            continue;
#if defined(AK_OS_LINUX)
        options.executable_fd = executable_fd;
#endif
        options.executable = path;
        // The probe loads the driver as the Compositor will, so it sees the same environment.
        auto process = Process::spawn_without_transport(ProcessType::Compositor, options);
        if (!process.is_error())
            return process.release_value();
        last_error = process.release_error();
    }
    return last_error;
}

NonnullOwnPtr<SystemProbeClient> SystemProbeClient::launch(Optional<Gfx::GpuDeviceIdentity> const& presentation_device, Function<void(PlatformFeatures::SystemFacts const&)> on_finish)
{
    auto client_owner = adopt_own(*new SystemProbeClient);
    auto& client = *client_owner;
    client.m_on_finish = move(on_finish);

    auto pipe = Core::System::pipe2(O_CLOEXEC);
    if (pipe.is_error()) {
        client.fail("Could not create a pipe for its report"sv);
        return client_owner;
    }
    auto output = Core::File::adopt_handle(move(pipe.value()[0]), Core::File::OpenMode::Read);
    if (output.is_error()) {
        client.fail("Could not create a pipe for its report"sv);
        return client_owner;
    }
    client.m_output = output.release_value();

    auto process = spawn_probe(presentation_device, pipe.value()[1]);
    pipe.value()[1].close();
    if (process.is_error()) {
        client.fail("It could not be launched"sv);
        return client_owner;
    }

    client.m_process = process.release_value();
    client.start_reading();
    return client_owner;
}

void SystemProbeClient::start_reading()
{
#if !defined(AK_OS_WINDOWS)
    if (m_output->set_blocking(false).is_error()) {
        fail("Its report could not be read"sv);
        return;
    }
#endif
    m_notifier = Core::Notifier::construct(Core::Notifier::Kind::Pipe, m_output->handle(), Core::Notifier::Type::Read);
    m_notifier->on_activation = [this] {
        read_available_output();
    };
    m_timeout_timer = Core::Timer::create_single_shot(timeout, [this] {
        if (read_available_output() == ReadResult::Pending)
            fail("It did not report in time"sv);
    });
    m_timeout_timer->start();
}

SystemProbeClient::~SystemProbeClient()
{
    if (!has_finished())
        terminate_probe();
}

SystemProbeClient::ReadResult SystemProbeClient::read_available_output()
{
    Array<u8, 4 * KiB> buffer;
    for (;;) {
#if defined(AK_OS_WINDOWS)
        DWORD available = 0;
        if (PeekNamedPipe(m_output->handle().native(), nullptr, 0, nullptr, &available, nullptr) && available == 0)
            return ReadResult::Pending;
#endif
        auto result = m_output->read_some(buffer);
        if (result.is_error()) {
            if (result.error().is_errno() && result.error().code() == EINTR)
                continue;
            if (result.error().is_errno() && result.error().code() == EAGAIN)
                return ReadResult::Pending;
            fail("Its report could not be read"sv);
            return ReadResult::Finished;
        }
        if (result.value().is_empty()) {
            finish_with_report();
            return ReadResult::Finished;
        }
        if (m_report.size() + result.value().size() > maximum_report_size) {
            fail("Its report was too large"sv);
            return ReadResult::Finished;
        }
        m_report.append(result.value());
    }
}

void SystemProbeClient::finish_with_report()
{
    auto facts = PlatformFeatures::SystemFacts::from_json(StringView { m_report.bytes() });
    if (facts.is_error()) {
        // A probe that died before reporting closed its output just the same.
        fail(m_report.is_empty() ? "It exited without a report"sv : "Its report could not be understood"sv);
        return;
    }
    finish(facts.release_value());
}

void SystemProbeClient::fail(StringView reason)
{
    terminate_probe();
    PlatformFeatures::SystemFacts facts;
    facts.probe_failure = MUST(String::from_utf8(reason));
    finish(move(facts));
}

void SystemProbeClient::finish(PlatformFeatures::SystemFacts facts)
{
    if (has_finished())
        return;
    m_facts = move(facts);
    stop_reading();

    if (m_on_finish)
        m_on_finish(*m_facts);
}

void SystemProbeClient::terminate_probe()
{
    if (m_process.has_value())
        (void)m_process->terminate(Core::Process::TerminationMode::Forceful);
    stop_reading();
}

void SystemProbeClient::stop_reading()
{
    if (m_notifier) {
        m_notifier->close();
        m_notifier = nullptr;
    }
    if (m_timeout_timer) {
        m_timeout_timer->stop();
        m_timeout_timer = nullptr;
    }
    m_output = nullptr;
    // The ProcessMonitor reaps the probe along with every other child.
    m_process.clear();
}

}
