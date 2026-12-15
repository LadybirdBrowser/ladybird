/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubRustFFI.h>
#include <Hub/Proxies.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <LibWebView/BrowserProcess.h>
#if defined(AK_OS_MACOS)
#    include <LibIPC/TransportBootstrapMach.h>
#elif defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <LibCore/InheritedHandles.h>
#    include <LibIPC/HandleBrokerServer.h>
#else
#    include <LibCore/InheritedHandles.h>
#endif
#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
#endif

#if defined(AK_OS_WINDOWS)
static ErrorOr<Core::Handle> take_ui_pipe(Optional<pid_t> ui_pid)
{
    if (!ui_pid.has_value())
        return Error::from_string_literal("The UI did not tell the Hub its process");
    HANDLE ui_process = OpenProcess(PROCESS_DUP_HANDLE, FALSE, static_cast<DWORD>(*ui_pid));
    if (!ui_process)
        return Error::from_windows_error();
    auto ui_process_handle = Core::Handle::adopt(ui_process);

    WebView::Application::handle_broker_server().add_child(ui_process_handle, TRY(Core::take_inherited_handle("ui-handle-broker"sv)));
    return Core::take_inherited_handle("ipc"sv);
}
#endif

namespace Hub::FFI {

struct Process {
    Main::Arguments arguments;
    OwnPtr<Application> application {};
    OwnPtr<ConnectionFromUI> connection {};
    Optional<Error> error {};
};

bool hub_create_application(Process* process, Startup* startup)
{
    auto application = Application::create(process->arguments);
    if (application.is_error()) {
        process->error = application.release_error();
        return false;
    }
    process->application = application.release_value();
    *startup = {
        .browser_is_unresponsive = process->application->browser_is_unresponsive(),
        .unresponsive_browser_exit_status = WebView::BrowserProcess::unresponsive_browser_exit_status,
        .should_exit_after_profile_coordination = process->application->should_exit_after_profile_coordination(),
        .headless = Application::browser_options().headless_mode.has_value(),
    };
    return true;
}

static ErrorOr<IPC::TransportHandle> take_ui_transport([[maybe_unused]] Application& application)
{
#if defined(AK_OS_MACOS)
    auto ports = TRY(IPC::bootstrap_transport_from_mach_server(application.ui_mach_server_name()));
    return IPC::TransportHandle { move(ports.receive_right), move(ports.send_right) };
#elif defined(AK_OS_WINDOWS)
    return IPC::TransportHandle { IPC::File::adopt_handle(TRY(take_ui_pipe(application.ui_process_id()))) };
#else
    return IPC::TransportHandle { IPC::File::adopt_fd(TRY(Core::take_inherited_socket("ipc"sv)).release()) };
#endif
}

bool hub_connect_to_ui(Process* process)
{
    auto& application = *process->application;
    auto transport = take_ui_transport(application);
    if (transport.is_error()) {
        process->error = transport.release_error();
        return false;
    }
    auto connection = ConnectionFromUI::create(transport.release_value());
    if (connection.is_error()) {
        process->error = connection.release_error();
        return false;
    }
    process->connection = connection.release_value();

    // NB: Translating and finding the location need a run loop on macOS, and the UI is the process that has one.
    if (application.ui_has_translator())
        application.set_translator(make<TranslatorInUI>());
    if (auto const* info = application.ui_info(); info && info->has_spell_checker)
        application.set_spell_checker(make<SpellCheckerInUI>(info->spell_checker_learns_for_every_tag, info->spell_checker_can_suggest));
    Core::GeolocationProvider::set_provider_functions(
        []() -> ErrorOr<NonnullOwnPtr<Core::GeolocationProvider>> { return make<GeolocationProviderInUI>(); },
        [] { return Application::the().ui_has_location_source(); });
    return true;
}

int hub_execute_application(Process* process)
{
    auto exit_code = process->application->execute();
    if (exit_code.is_error()) {
        process->error = exit_code.release_error();
        return 1;
    }
    return exit_code.release_value();
}

}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif
    AK::set_rich_debug_enabled(true);

    Hub::FFI::Process process { .arguments = arguments };
    auto exit_code = Hub::FFI::hub_run(&process, { arguments.argv, static_cast<size_t>(arguments.argc) });
    if (process.error.has_value())
        return process.error.release_value();
    return exit_code;
}
