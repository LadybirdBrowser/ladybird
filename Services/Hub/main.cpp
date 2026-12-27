/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubRustFFI.h>
#include <Hub/LaunchArguments.h>
#include <Hub/Proxies.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <LibWebView/BrowserProcess.h>
#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <LibCore/InheritedHandles.h>
#    include <LibIPC/HandleBrokerServer.h>
#    include <LibSandbox/ComCallersWindows.h>
#    include <ScreenCaptureServer/SandboxPolicy.h>
#else
#    include <signal.h>
#endif

namespace Hub::FFI {

struct Process {
    Main::Arguments arguments;
    OwnPtr<Application> application {};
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
        .browser = &process->application->browser(),
        .ui_mach_server_name = process->application->ui_mach_server_name().bytes(),
    };
    return true;
}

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

void* hub_take_ui_pipe(Process* process)
{
    auto pipe = take_ui_pipe(process->application->ui_process_id());
    if (pipe.is_error()) {
        process->error = pipe.release_error();
        return nullptr;
    }
    return pipe.release_value().release();
}
#endif

static void install_ui_proxies(Application& application)
{
    // NB: Translation on macOS needs the UI's run loop.
    if (application.ui_has_translator())
        application.set_translator(make<TranslatorInUI>());
    if (auto const* info = application.ui_info(); info && info->has_spell_checker)
        application.set_spell_checker(make<SpellCheckerInUI>(info->spell_checker_learns_for_every_tag, info->spell_checker_can_suggest));
}

int hub_execute_application(Process* process, Service const* service)
{
    Optional<ConnectionFromUI> connection;
    if (service) {
        connection.emplace(*service);
        install_ui_proxies(*process->application);
    }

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
    // The UI process waits for the Hub while a window resizes, so the Hub's main thread runs at the UI's own QoS.
    if (auto result = Core::Platform::adopt_foreground_application_task_role(); result.is_error())
        warnln("Could not adopt the foreground application task role: {}", result.error());
    if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInteractive); result.is_error())
        warnln("Could not set main thread QoS: {}", result.error());

#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#else
    // NB: The ScreenCaptureServer captures through the capture items that the Hub makes, which COM only lets it use if
    //     the Hub admits it before anything in the Hub uses COM.
    if (auto result = Sandbox::admit_helpers_to_com_objects_of_this_process(ScreenCaptureServer::sandbox_policy()); result.is_error())
        warnln("Unable to let the ScreenCaptureServer use what the Hub makes for it: {}", result.error());
#endif
    AK::set_rich_debug_enabled(true);

    Hub::FFI::Process process { .arguments = arguments };
    auto launch = Hub::LaunchArguments::inspect(arguments.strings.slice(1));
    // NB: Application::initialize() checks for a location source when setting the initial permission defaults,
    //     before the Hub connects to the UI. The UI tells us about its source in the launch arguments.
    if (!launch.headless) {
        Core::GeolocationProvider::set_provider_functions(
            []() -> ErrorOr<NonnullOwnPtr<Core::GeolocationProvider>> { return make<Hub::GeolocationProviderInUI>(); },
            [] { return Hub::Application::the().ui_has_location_source(); });
    }

    auto exit_code = Hub::FFI::hub_run(&process, launch.ui_process_id.value_or(0), launch.headless);
    if (process.error.has_value())
        return process.error.release_value();
    return exit_code;
}
