/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibWebView/ProcessMonitor.h>
#if !defined(AK_OS_WINDOWS)
#    include <LibCore/System.h>
#endif

namespace WebView {

ProcessMonitor::ProcessMonitor(Function<void(pid_t, Optional<int> exit_status)> exit_handler)
    : m_on_process_exit(move(exit_handler))
{
#if !defined(AK_OS_WINDOWS)
    m_signal_handle = Core::EventLoop::register_signal(SIGCHLD, [this](int) {
        handle_exited_processes();
    });
#endif
}

#if !defined(AK_OS_WINDOWS)
void ProcessMonitor::handle_exited_processes()
{
    auto result = Core::System::waitpid(-1, WNOHANG);
    while (!result.is_error() && result.value().pid > 0) {
        auto& [pid, status] = result.value();
        if (m_monitored_processes.contains(pid)) {
            if (WIFEXITED(status) || WIFSIGNALED(status)) {
                m_monitored_processes.remove(pid);
                m_on_process_exit(pid, status);
            }
        }
        result = Core::System::waitpid(-1, WNOHANG);
    }
}
#endif

ProcessMonitor::~ProcessMonitor()
{
#if defined(AK_OS_WINDOWS)
    for (pid_t pid : m_monitored_processes) {
        Core::EventLoop::unregister_process(pid);
    }
#else
    Core::EventLoop::unregister_signal(m_signal_handle);
#endif
}

void ProcessMonitor::add_process(Core::Process const& process)
{
    auto pid = process.pid();
    if (m_monitored_processes.set(pid, AK::HashSetExistingEntryBehavior::Keep) != AK::HashSetResult::InsertedNewEntry)
        return;

#if defined(AK_OS_WINDOWS)
    auto result = Core::EventLoop::register_process(process, [this](pid_t pid, Optional<int> exit_code) {
        m_monitored_processes.remove(pid);
        m_on_process_exit(pid, exit_code);
    });
    if (result.is_error()) {
        warnln("Could not watch process {} for its exit: {}", pid, result.error());
        m_monitored_processes.remove(pid);
    }
#endif
}

}
