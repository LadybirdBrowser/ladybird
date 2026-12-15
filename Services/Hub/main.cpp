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
#include <LibIPC/StartupTransport.h>
#include <LibMain/Main.h>
#include <LibWebView/BrowserProcess.h>
#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <LibCore/InheritedHandles.h>
#    include <LibIPC/HandleBrokerServer.h>
#    include <LibIPC/Transport.h>
#else
#    include <signal.h>
#endif

#if defined(AK_OS_WINDOWS)
static ErrorOr<NonnullOwnPtr<IPC::Transport>> take_over_connection_to_ui(Optional<pid_t> ui_pid)
{
    if (!ui_pid.has_value())
        return Error::from_string_literal("The UI did not tell the Hub its process");
    HANDLE ui_process = OpenProcess(PROCESS_DUP_HANDLE, FALSE, static_cast<DWORD>(*ui_pid));
    if (!ui_process)
        return Error::from_windows_error();
    auto ui_process_handle = Core::Handle::adopt(ui_process);

    WebView::Application::handle_broker_server().add_child(ui_process_handle, TRY(Core::take_inherited_handle("ui-handle-broker"sv)));
    return IPC::Transport::adopt_pipe(TRY(Core::take_inherited_handle("ipc"sv)));
}
#endif

namespace Hub::FFI {

struct Process {
    Main::Arguments arguments;
    OwnPtr<Application> application {};
    RefPtr<ConnectionFromUI> connection {};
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

bool hub_connect_to_ui(Process* process)
{
    auto& application = *process->application;
#if defined(AK_OS_WINDOWS)
    auto transport = take_over_connection_to_ui(application.ui_process_id());
#else
    auto transport = IPC::take_over_startup_transport(application.ui_mach_server_name());
#endif
    if (transport.is_error()) {
        process->error = transport.release_error();
        return false;
    }
    process->connection = ConnectionFromUI::construct(transport.release_value());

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
