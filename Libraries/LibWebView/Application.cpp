/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Checked.h>
#include <AK/Debug.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <AK/Math.h>
#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <AK/TemporaryChange.h>
#include <AK/Time.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/Directory.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibCore/TimeZoneWatcher.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Database.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibDevTools/FirefoxClient.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/FontService.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Cookie/IncludeCredentials.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/ChannelEnd.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibUnicode/TimeZone.h>
#include <LibWebCommon/CSS/PropertyList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Loader/ContentBlocking.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebCommon/WebDriver/Screenshot.h>
#include <LibWebCommon/WebDriver/TimeoutsConfiguration.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowserArguments.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CompositorClient.h>
#include <LibWebView/CompositorPresentationClient.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/DevToolsSiteStore.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionCookies.h>
#include <LibWebView/ExtensionDownloads.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/ExtensionIdle.h>
#include <LibWebView/ExtensionNativeApplication.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/FileSystemStore.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ImageDecoderManager.h>
#include <LibWebView/IndexedDBRegistry.h>
#include <LibWebView/IndexedDBStore.h>
#include <LibWebView/NoOpCaptureAuthorizer.h>
#include <LibWebView/NoOpDefaultBrowser.h>
#include <LibWebView/NoOpNotificationBackend.h>
#include <LibWebView/NotificationManager.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/PictureInPictureManager.h>
#include <LibWebView/PictureInPictureWindow.h>
#include <LibWebView/ProcessType.h>
#include <LibWebView/ReportSubmission.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/SiteCompatibility.h>
#include <LibWebView/SpellChecker.h>
#include <LibWebView/StorageAreaRegistry.h>
#include <LibWebView/SystemProbeClient.h>
#include <LibWebView/TabDiscarder.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/Translator.h>
#include <LibWebView/UIRequestSession.h>
#include <LibWebView/URL.h>
#include <LibWebView/UpdateCheck.h>
#include <LibWebView/UserAgent.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverBiDi.h>
#include <LibWebView/WebDriverBrowserConnection.h>
#include <LibWebView/WebUI/ExtensionsUI.h>
#include <LibWebView/WebUI/SettingsUI.h>
#include <LibWebView/WebUI/SupportUI.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>
#include <RustFFI.h>

#if !defined(AK_OS_WINDOWS)
#    include <LibWebView/TerminalWebView.h>
#endif

#if defined(AK_OS_MACOS)
#    include <LibIPC/MachBootstrapListener.h>
#    include <LibIPC/Transport.h>
#    include <LibIPC/TransportBootstrapMach.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <LibIPC/HandleBrokerServer.h>
#    include <LibWebView/HelperOutputRelay.h>
#endif

#include <signal.h>
#if !defined(AK_OS_WINDOWS)
#    include <sys/wait.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace WebView {

static constexpr size_t maximum_content_blocker_list_size = 64 * MiB;
static constexpr size_t maximum_combined_content_blocker_list_size = 256 * MiB;

Application* Application::s_the = nullptr;

static constexpr double default_display_refresh_rate = 60.0;
static constexpr i32 browsing_database_busy_timeout_ms = 250;

#if defined(AK_OS_WINDOWS)
// Windows raises these for Ctrl+C and Ctrl+Break in the console of the process.
static constexpr Array signals_that_stop_a_run { SIGINT, SIGBREAK };
#else
static constexpr Array signals_that_stop_a_run { SIGINT, SIGTERM };
#endif

static double sanitized_display_refresh_rate(double refresh_rate)
{
    if (refresh_rate != refresh_rate || refresh_rate <= 0 || refresh_rate >= AK::Infinity<double>)
        return default_display_refresh_rate;
    return refresh_rate;
}

struct ApplicationSettingsObserver final : public SettingsObserver {
    AK_ALLOC_WITH_KMALLOC;

    virtual void appearance_changed() override
    {
        Application::the().appearance_changed({});
        Application::the().extension_settings_may_have_changed();
    }

    virtual void new_tab_page_url_changed() override
    {
        Application::the().extension_settings_may_have_changed();
    }

    virtual void tab_settings_changed() override
    {
        Application::the().tab_settings_changed({});
        Application::the().extension_settings_may_have_changed();
    }

    virtual void languages_changed() override
    {
        Application::the().languages_changed({});
    }

    virtual void global_privacy_control_changed() override
    {
        Application::the().global_privacy_control_changed({});
        Application::the().extension_settings_may_have_changed();
    }

    virtual void dns_settings_changed() override
    {
        Application::request_server_manager().dns_settings_changed();
    }

    virtual void background_networking_settings_changed() override
    {
        Application::the().background_networking_settings_changed({});
    }

    virtual void content_blocker_settings_changed() override
    {
        Application::the().content_blocker_settings_changed({});
        Application::the().extension_settings_may_have_changed();
    }

    virtual void permission_settings_changed(Web::Permissions::PermissionName) override
    {
        Application::the().permission_settings_changed({});
    }

    virtual void config_variable_changed(ConfigVariableID id) override
    {
        if (id == ConfigVariableID::MaximumDiskCacheSize)
            Application::request_server_manager().disk_cache_settings_changed();
        else if (id == ConfigVariableID::AllowUnsignedExtensions)
            Application::the().allow_unsigned_extensions_setting_changed({});
        else if (id == ConfigVariableID::DisableHighDynamicRangeSurfaces)
            Application::the().update_compositor_high_dynamic_range_surfaces();
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
        else if (id == ConfigVariableID::UpdateCheckInterval && Application::the().update_checker())
            Application::the().update_checker()->settings_changed();
#endif
    }
};

struct ApplicationPermissionManagerObserver final : public PermissionManagerObserver {
    AK_ALLOC_WITH_KMALLOC;

    virtual void permissions_changed(PermissionManager const& manager) override
    {
        Application::the().permissions_changed({}, manager);
    }
};

Application::Application(Optional<ByteString> ladybird_binary_path)
    : m_site_compatibility_data(JsonArray {})
{
    VERIFY(!s_the);
    s_the = this;

    m_media_session_coordinator.on_action = [](MediaSessionSource source, Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek) {
        auto view = ViewImplementation::find_view_by_id(source.view_id);
        if (!view.has_value() || !view->has_traversable())
            return;
        view->traversable().for_each_hosting_page([&](WebContentPage& page) {
            if (page.id() != source.page_id || !page.is_open())
                return;
            // A command from the platform's media controls is the user's gesture, like a click on a notification.
            page.give_user_activation();
            page.async_media_session_action(action, seek_offset, seek_time, fast_seek);
        });
    };

    platform_init(move(ladybird_binary_path));

#if defined(AK_OS_LINUX)
    // A package update can replace even a helper that the Hub hasn't launched yet. Keep its executable until restart.
    auto keep_executable = [&](StringView name) {
        auto result = get_paths_for_helper_process(name);
        if (result.is_error())
            return;
        auto paths = result.release_value();
        for (size_t i = 0; i < paths.size(); ++i) {
            auto const& path = paths[i];
            if (!FileSystem::is_regular_file(path) || Core::System::access(path, X_OK).is_error())
                continue;
            auto handle = open_helper_executable(path);
            if (!handle.is_valid())
                return;
            if (i != 0)
                paths.prepend(paths.take(i));
            m_helper_executables.set(name, HelperExecutable { move(paths), move(handle) });
            return;
        }
    };
    static constexpr ProcessType helper_types[] {
        ProcessType::Compositor,
        ProcessType::WebContent,
        ProcessType::RequestServer,
        ProcessType::ImageDecoder,
        ProcessType::MediaServer,
        ProcessType::AudioServer,
        ProcessType::CameraServer,
        ProcessType::ScreenCaptureServer,
        ProcessType::VideoDecoderServer,
        ProcessType::WebRTCClient,
    };
    for (auto type : helper_types)
        keep_executable(process_name_from_type(type));
    keep_executable("ladybird-probe"sv);
    keep_executable("ladybird-symbolizer"sv);
#endif
}

ErrorOr<Application::HelperProcessPaths> Application::helper_process_paths(StringView name) const
{
#if defined(AK_OS_LINUX)
    if (auto it = m_helper_executables.find(name); it != m_helper_executables.end())
        return HelperProcessPaths { it->value.paths, it->value.handle.fd() };
#endif
    return HelperProcessPaths { TRY(get_paths_for_helper_process(name)), {} };
}

void Application::clear_helper_executables_for_testing()
{
#if defined(AK_OS_LINUX)
    m_helper_executables.clear();
#endif
}

void Application::set_media_session_platform_backend(OwnPtr<MediaSessionPlatformBackend> backend)
{
    m_media_session_coordinator.set_platform_backend(move(backend));
}

OwnPtr<MediaSessionPlatformBackend> Application::create_media_session_platform_backend()
{
    return {};
}

#if defined(LADYBIRD_PGO_GENERATE)
static bool has_exited(Core::Process const& process)
{
#    if defined(AK_OS_WINDOWS)
    return WaitForSingleObject(process.handle().native(), 0) == WAIT_OBJECT_0;
#    else
    auto result = Core::System::waitpid(process.pid(), WNOHANG);
    if (result.is_error())
        return result.error().code() == ECHILD;
    return result.value().pid != 0;
#    endif
}

// An instrumented helper writes its profile as it exits, and is ended along with this process. A helper exits once
// every connection to it is closed. The last of those close with the members of the Application, so this is the first
// member, which is destroyed after the others.
Application::ExitingHelpers::~ExitingHelpers()
{
    static constexpr auto time_for_helpers_to_exit = AK::Duration::from_seconds(5);
    auto deadline = MonotonicTime::now() + time_for_helpers_to_exit;
    while (MonotonicTime::now() < deadline) {
        processes.remove_all_matching(has_exited);
        if (processes.is_empty())
            return;
        (void)Core::System::sleep_ms(10);
    }
}
#endif

SystemPromptScope::SystemPromptScope()
{
    Application::the().did_open_system_prompt();
}

SystemPromptScope::~SystemPromptScope()
{
    if (Application::is_initialized())
        Application::the().did_close_system_prompt();
}

Application::~Application()
{
    close_all_extension_popups();
    close_all_extension_sidebars();
    m_views_being_unloaded.clear();

    // NB: The sessions stop listening to the views as they end, with what is still here for that.
    m_devtools.clear();

    // No event loop runs the handlers during teardown, so a signal from here on takes its default action again.
    for (auto handler : m_session_signal_handlers)
        Core::EventLoop::unregister_signal(handler);

#if defined(AK_OS_MACOS)
    // Stop bootstrap callbacks before destroying the state they use.
    m_mach_port_server.clear();
#endif

    if (m_compositor_client)
        m_compositor_client->on_death = nullptr;
    if (m_compositor_presentation_client)
        m_compositor_presentation_client->on_death = nullptr;

    if (m_cpu_profiler_process.has_value()) {
#if !defined(AK_OS_WINDOWS)
        for (auto handler : m_cpu_profiler_signal_handlers)
            Core::EventLoop::unregister_signal(handler);
        auto wait_result = Core::System::waitpid(m_cpu_profiler_process->pid(), WNOHANG);
        while (wait_result.is_error() && wait_result.error().code() == EINTR)
            wait_result = Core::System::waitpid(m_cpu_profiler_process->pid(), WNOHANG);
        if (!wait_result.is_error() && wait_result.value().pid == 0) {
            if (auto result = Core::System::kill(m_cpu_profiler_process->pid(), SIGINT); result.is_error())
                warnln("Unable to stop CPU profiler: {}", result.error());
            if (auto result = m_cpu_profiler_process->wait_for_termination(); result.is_error())
                warnln("Unable to wait for CPU profiler: {}", result.error());
        } else if (wait_result.is_error() && wait_result.error().code() != ECHILD) {
            warnln("Unable to query CPU profiler: {}", wait_result.error());
        }
#endif
        m_cpu_profiler_process.clear();
        m_cpu_profiler_control_socket.clear();
    }

    // NB: Unloading the extensions closes their background pages, views that no window owns, while what those views
    //     use is still here.
    if (m_extension_registry)
        m_extension_registry->unload_all_for_exit();
    m_extension_registry = nullptr;
    ExtensionNativeApplication::end_all_for_exit();

    m_spare_web_content_process = nullptr;

    PictureInPictureManager::the().destroy_all_windows();

    // Connection die() handlers use the process manager, so destroy the processes while it is still reachable.
    if (m_process_manager) {
        m_process_manager->remove_all_processes();
#if defined(LADYBIRD_PGO_GENERATE)
        m_exiting_helpers.processes = m_process_manager->take_removed_processes();
#endif
    }
    m_process_manager = nullptr;

    s_the = nullptr;
}

void Application::quit_for_signal()
{
    m_event_loop->quit(0);
}

bool Application::claim_cpu_profiler(ProcessType process_type)
{
    if (m_cpu_profiler_claimed || m_browser_options.profile_tool != ProfileTool::CPU || m_browser_options.profile_helper_process != process_type)
        return false;
    m_cpu_profiler_claimed = true;
    return true;
}

void Application::set_cpu_profiler_process(Core::Process process, OwnPtr<Core::File> control_socket)
{
    VERIFY(!m_cpu_profiler_process.has_value());
    m_cpu_profiler_process = move(process);
    m_cpu_profiler_control_socket = move(control_socket);
#if !defined(AK_OS_WINDOWS)
    m_cpu_profiler_signal_handlers.append(Core::EventLoop::register_signal(SIGINT, [this](int) { m_event_loop->quit(0); }));
    m_cpu_profiler_signal_handlers.append(Core::EventLoop::register_signal(SIGTERM, [this](int) { m_event_loop->quit(0); }));
#endif
}

ErrorOr<NonnullRefPtr<Requests::RequestClient>> Application::request_server_client(BrowsingSession& session)
{
    auto instance = TRY(request_server_manager().browser_instance(session));
    return instance->ui_client();
}

Requests::RequestControlClient& Application::request_server_control_client()
{
    auto instance = request_server_manager().browser_instance(default_session());
    if (instance.is_error()) {
        warnln("\033[31;1mUnable to launch RequestServer: {}\033[0m", instance.error());
        VERIFY_NOT_REACHED();
    }
    return instance.value()->control_client();
}

static bool parse_feature_list(StringView list, HashTable<PlatformFeatures::Feature>& features)
{
    for (auto id : list.split_view(',')) {
        auto feature = PlatformFeatures::feature_from_id(id);
        if (!feature.has_value()) {
            warnln("Unknown platform feature: {}", id);
            return false;
        }
        features.set(*feature);
    }
    return true;
}

void BrowserArguments::add_options(Core::ArgsParser& args_parser)
{
    args_parser.set_general_help("The Ladybird web browser :^)");
    args_parser.add_positional_argument(raw_urls, "URLs to open", "url", Core::ArgsParser::Required::No);

    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Optional,
        .help_string = "Run Ladybird without a browser window. Mode may be 'screenshot' (default), 'layout-tree', 'text', 'manual', or 'terminal'.",
        .long_name = "headless",
        .value_name = "mode",
        .accept_value = [&](StringView value) {
            if (headless_mode.has_value())
                return false;

            if (value.is_empty() || value.equals_ignoring_ascii_case("screenshot"sv))
                headless_mode = HeadlessMode::Screenshot;
            else if (value.equals_ignoring_ascii_case("layout-tree"sv))
                headless_mode = HeadlessMode::LayoutTree;
            else if (value.equals_ignoring_ascii_case("text"sv))
                headless_mode = HeadlessMode::Text;
            else if (value.equals_ignoring_ascii_case("manual"sv))
                headless_mode = HeadlessMode::Manual;
#if !defined(AK_OS_WINDOWS)
            else if (value.equals_ignoring_ascii_case("terminal"sv))
                headless_mode = HeadlessMode::Terminal;
#endif

            return headless_mode.has_value();
        },
    });

    args_parser.add_option(screenshot_delay, "Set the number of seconds to wait before taking a screenshot (only supported for headless screenshot mode)", "screenshot-delay", 0, "seconds");
    args_parser.add_option(screenshot_path, "Save screenshots to the given location (only supported for headless screenshot mode)", "screenshot-path", 0, "path");
    args_parser.add_option(window_width, "Set viewport width in pixels (default: 800) (currently only supported for headless mode)", "window-width", 0, "pixels");
    args_parser.add_option(window_height, "Set viewport height in pixels (default: 600) (currently only supported for headless mode)", "window-height", 0, "pixels");
    args_parser.add_option(device_pixel_ratio, "Set the device pixel ratio (default: 1) (only supported for headless terminal mode)", "device-pixel-ratio", 0, "ratio");
#if !defined(AK_OS_WINDOWS)
    args_parser.add_option(hide_status_line, "Use the whole pane for the page except while the Ctrl+L URL prompt is open (only supported for headless terminal mode)", "hide-status-line");
#endif
    args_parser.add_option(certificates, "Path to a certificate file", "certificate", 'C', "certificate");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "URL of a PAC file (not supported yet, requests fail)",
        .long_name = "proxy-autoconfig-url",
        .value_name = "url",
        .accept_value = [&](StringView value) {
            if (!URL::Parser::basic_parse(value).has_value())
                return false;
            proxy_autoconfig_url = value;
            return true;
        },
        .hide_mode = Core::ArgsParser::OptionHideMode::CommandLineAndMarkdown,
    });
    args_parser.add_option(new_window, "Force opening in a new window", "new-window", 'n');
    args_parser.add_option(private_window, "Make the window opened by --new-window private", "private");
#if !defined(AK_OS_WINDOWS)
    // FIXME: Offer this on Windows as well, once an unresponsive browser can be ended there.
    args_parser.add_option(replace_browser_from_before, "End a browser that is running for the profile if it is unresponsive and started before this time, and start in its place", "replace-unresponsive-browser-from-before", 0, "unix-time-in-milliseconds");
#endif
#if !defined(AK_OS_ANDROID)
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(profile_name, "Select or create a named profile", "profile", 0, "name");
    args_parser.add_option(profile_path, "Use a self-contained profile at an absolute path", "profile-path", 0, "path");
    args_parser.add_option(temporary_profile, "Use a temporary profile that is removed on clean shutdown", "temporary-profile");
#endif
    args_parser.add_option(allow_popups, "Disable popup blocking by default", "allow-popups");
    args_parser.add_option(disable_scripting, "Disable scripting by default", "disable-scripting");
    args_parser.add_option(disable_sql_database, "Disable SQL database", "disable-sql-database");
    args_parser.add_option(file_scheme_urls_have_tuple_origins, "Treat file:// URLs as having tuple origins", "tuple-file-origins");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Wait for a debugger to attach to each process of the given name (ladybird-render, ladybird-net, etc.)",
        .long_name = "debug-process",
        .value_name = "process-name",
        .accept_value = [&](StringView value) {
            if (value.is_empty())
                return false;

            debug_processes.append(value);
            return true;
        } });
    args_parser.add_option(profile_process, "Profile the given process name (ladybird-render, ladybird-net, etc.)", "profile-process", 0, "process-name");
    args_parser.add_option(profile_tool, "Select the profiler to use: 'callgrind' (default) or 'cpu'", "profile-tool", 0, "tool");
    args_parser.add_option(profile_output, "Write CPU profiler output to the given path", "profile-output", 0, "path");
#if defined(AK_OS_MACOS)
    args_parser.add_option(webdriver_browser_endpoint, "Mach server name for the browser's WebDriver IPC", "webdriver-browser-mach-server-name", 0, "name", Core::ArgsParser::OptionHideMode::CommandLineAndMarkdown);
#else
    args_parser.add_option(webdriver_browser_endpoint, "Path to WebDriver IPC for the browser", "webdriver-browser-path", 0, "path", Core::ArgsParser::OptionHideMode::CommandLineAndMarkdown);
#endif
    args_parser.add_option(enable_test_mode, "Enable test mode", "test-mode");
    args_parser.add_option(log_all_js_exceptions, "Log all JavaScript exceptions", "log-all-js-exceptions");
    args_parser.add_option(disable_http_memory_cache, "Disable HTTP memory cache", "disable-http-memory-cache");
    args_parser.add_option(disable_http_disk_cache, "Disable HTTP disk cache", "disable-http-disk-cache");
    args_parser.add_option(maximum_site_request_servers, "How many RequestServers a session may have for the sites it visits, 0 to share one", "max-site-request-servers", 0, "count");
    args_parser.add_option(web_content_memory_limit_in_mebibytes, "How much memory a WebContent process may use before it is ended, 0 for no limit", "web-content-memory-limit", 0, "MiB");
    args_parser.add_option(disable_content_blocker, "Disable content blocker", "disable-content-blocker");
    args_parser.add_option(disable_sandbox, "Disable helper process sandboxing", "disable-sandbox");
    args_parser.add_option(disable_zygote, "Start every renderer from its executable, and none as a copy of the zygote", "disable-zygote");
    args_parser.add_option(force_video_decoder_server, "Also decode video that has no hardware decoder in the VideoDecoderServer", "force-video-decoder-server");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Path to a content blocker list. May be specified multiple times.",
        .long_name = "content-blocker-list",
        .value_name = "path",
        .accept_value = [&](ByteString value) {
            if (value.is_empty())
                return false;

            content_blocker_list_paths.append(move(value));
            return true;
        },
    });
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Load an unpacked WebExtension directory or a Mozilla-signed XPI. May be specified multiple times.",
        .long_name = "load-extension",
        .value_name = "path",
        .accept_value = [&](ByteString value) {
            if (value.is_empty())
                return false;

            extension_directories.append(move(value));
            return true;
        },
    });
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Forget the internal UUID of the WebExtension with the given ID, and the directory that the ID is bound to, so that the ID is free for an extension in another directory. May be specified multiple times.",
        .long_name = "forget-extension",
        .value_name = "id",
        .accept_value = [&](ByteString value) {
            if (value.is_empty())
                return false;

            extension_ids_to_forget.append(move(value));
            return true;
        },
    });
    args_parser.add_option(enable_autoplay, "Enable multimedia autoplay", "enable-autoplay");
    args_parser.add_option(expose_experimental_interfaces, "Expose experimental IDL interfaces", "expose-experimental-interfaces");
    args_parser.add_option(expose_internals_object, "Expose internals object", "expose-internals-object");
    args_parser.add_option(force_cpu_painting, "Force CPU painting, the same as --disable-features=gpu_painting", "force-cpu-painting");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Turn off platform features, and the features that depend on them",
        .long_name = "disable-features",
        .value_name = "feature,...",
        .accept_value = [&](StringView value) -> ErrorOr<bool> {
            return parse_feature_list(value, disabled_features);
        },
    });
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Turn on platform features despite the blocklist, where the system supports them",
        .long_name = "force-enable-features",
        .value_name = "feature,...",
        .accept_value = [&](StringView value) -> ErrorOr<bool> {
            return parse_feature_list(value, force_enabled_features);
        },
    });
    args_parser.add_option(force_fontconfig, "Force using fontconfig for font loading", "force-fontconfig");
    args_parser.add_option(collect_garbage_on_every_allocation, "Collect garbage after every JS heap allocation", "collect-garbage-on-every-allocation", 'g');
    args_parser.add_option(disable_scrollbar_painting, "Don't paint horizontal or vertical scrollbars on the main viewport", "disable-scrollbar-painting");
    args_parser.add_option(dns_server_address, "Set the DNS server address", "dns-server", 0, "host|address");
    args_parser.add_option(dns_server_port, "Set the DNS server port", "dns-port", 0, "port (default: 53 or 853 if --dot)");
    args_parser.add_option(use_dns_over_tls, "Use DNS over TLS", "dot");
    args_parser.add_option(validate_dnssec_locally, "Validate DNSSEC locally", "dnssec");
    args_parser.add_option(default_time_zone, "Default time zone", "default-time-zone", 0, "time-zone-id");
    args_parser.add_option(resource_substitution_map_path, "Path to JSON file mapping URLs to local files", "resource-map", 0, "path");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Optional,
        .help_string = "Enable the Firefox DevTools server (port 0 selects and reports an available port)",
        .long_name = "devtools",
        .value_name = "port",
        .accept_value = [&](StringView value) {
            if (value.is_empty())
                devtools_port = WebView::default_devtools_port;
            else
                devtools_port = value.to_number<u16>();

            return devtools_port.has_value();
        },
    });

    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Name of the User-Agent preset to use in place of the default User-Agent",
        .long_name = "user-agent-preset",
        .value_name = "name",
        .accept_value = [&](StringView value) {
            user_agent_preset = normalize_user_agent_name(value);
            return user_agent_preset.has_value();
        },
    });
}

ErrorOr<void> BrowserArguments::build_options(BrowserOptions& browser_options, RequestServerOptions& request_server_options, WebContentOptions& web_content_options)
{
    if (!dns_server_port.has_value())
        dns_server_port = use_dns_over_tls ? 853 : 53;

    Vector<ProcessType> debug_process_types;
    Optional<ProcessType> profile_process_type;
    auto selected_profile_tool = ProfileTool::Callgrind;

    for (auto& process_name : debug_processes) {
        auto type = process_type_from_name(process_name);
        if (!type.has_value()) {
            warnln("Unknown process name '{}'. Processes are named after their executables, such as ladybird-render.", process_name);
            return Error::from_string_literal("--debug-process was given an unknown process name");
        }
        debug_process_types.append(*type);
    }
    if (profile_process.has_value()) {
        profile_process_type = process_type_from_name(*profile_process);
        if (!profile_process_type.has_value()) {
            warnln("Unknown process name '{}'. Processes are named after their executables, such as ladybird-render.", *profile_process);
            return Error::from_string_literal("--profile-process was given an unknown process name");
        }
    }
    if (profile_tool.has_value()) {
        if (*profile_tool == "callgrind"sv)
            selected_profile_tool = ProfileTool::Callgrind;
        else if (*profile_tool == "cpu"sv)
            selected_profile_tool = ProfileTool::CPU;
        else
            return Error::from_string_literal("--profile-tool must be 'callgrind' or 'cpu'");
    }
    if (profile_tool.has_value() && !profile_process.has_value())
        return Error::from_string_literal("--profile-tool requires --profile-process");
    if (profile_output.has_value() && selected_profile_tool != ProfileTool::CPU)
        return Error::from_string_literal("--profile-output requires --profile-tool cpu");

    browser_options = {
        .urls = {},
        .raw_urls = move(raw_urls),
        .headless_mode = headless_mode,
        .show_terminal_status_line = hide_status_line ? ShowTerminalStatusLine::No : ShowTerminalStatusLine::Yes,
        .new_window = private_window ? NewWindow::Private : (new_window ? NewWindow::Yes : NewWindow::No),
        .allow_popups = allow_popups ? AllowPopups::Yes : AllowPopups::No,
        .disable_scripting = disable_scripting ? DisableScripting::Yes : DisableScripting::No,
        .disable_sql_database = disable_sql_database ? DisableSQLDatabase::Yes : DisableSQLDatabase::No,
        .debug_helper_processes = move(debug_process_types),
        .profile_helper_process = move(profile_process_type),
        .profile_tool = selected_profile_tool,
        .profile_output = profile_output.has_value() ? Optional<ByteString> { *profile_output } : OptionalNone {},
        .dns_settings = (dns_server_address.has_value()
                ? Optional<DNSSettings> { use_dns_over_tls
                          ? DNSSettings(DNSOverTLS(dns_server_address.release_value(), *dns_server_port, validate_dnssec_locally))
                          : DNSSettings(DNSOverUDP(dns_server_address.release_value(), *dns_server_port, validate_dnssec_locally)) }
                : OptionalNone()),
        .devtools_port = devtools_port,
        .enable_content_blocker = disable_content_blocker ? EnableContentBlocker::No : EnableContentBlocker::Yes,
        .disable_sandbox = disable_sandbox ? DisableSandbox::Yes : DisableSandbox::No,
        .disable_zygote = disable_zygote ? DisableZygote::Yes : DisableZygote::No,
        .force_video_decoder_server = force_video_decoder_server ? ForceVideoDecoderServer::Yes : ForceVideoDecoderServer::No,
    };

    if (web_content_memory_limit_in_mebibytes.has_value()) {
        if (*web_content_memory_limit_in_mebibytes > NumericLimits<u64>::max() / MiB)
            return Error::from_string_literal("The WebContent memory limit is too large");
        browser_options.web_content_memory_limit_in_bytes = *web_content_memory_limit_in_mebibytes * MiB;
    }
    if (screenshot_delay.has_value())
        browser_options.screenshot_delay = *screenshot_delay;
    if (screenshot_path.has_value())
        browser_options.screenshot_path = *screenshot_path;
    if (window_width.has_value())
        browser_options.window_width = *window_width;
    if (window_height.has_value())
        browser_options.window_height = *window_height;
    if (device_pixel_ratio.has_value())
        browser_options.device_pixel_ratio = *device_pixel_ratio;

#if !defined(AK_OS_WINDOWS)
    if (headless_mode == HeadlessMode::Terminal)
        TRY(TerminalWebView::take_over_terminal());
#endif

    if (webdriver_browser_endpoint.has_value())
        browser_options.webdriver_browser_endpoint = *webdriver_browser_endpoint;

    auto http_disk_cache_mode = HTTPDiskCacheMode::Enabled;
    if (disable_http_disk_cache)
        http_disk_cache_mode = HTTPDiskCacheMode::Disabled;

    request_server_options = {
        .certificates = move(certificates),
        .cache_path = {},
        .http_disk_cache_mode = http_disk_cache_mode,
        .resource_substitution_map_path = resource_substitution_map_path.has_value() ? Optional<ByteString> { *resource_substitution_map_path } : OptionalNone {},
        .proxy_configuration = HTTP::ProxyConfiguration::from_environment(),
        .maximum_site_request_servers = maximum_site_request_servers.value_or(RequestServerOptions {}.maximum_site_request_servers),
    };

    web_content_options = {
        .user_agent_preset = move(user_agent_preset),
        .is_test_mode = enable_test_mode ? IsTestMode::Yes : IsTestMode::No,
        .log_all_js_exceptions = log_all_js_exceptions ? LogAllJSExceptions::Yes : LogAllJSExceptions::No,
        .enable_http_memory_cache = disable_http_memory_cache ? EnableMemoryHTTPCache::No : EnableMemoryHTTPCache::Yes,
        .expose_experimental_interfaces = expose_experimental_interfaces ? ExposeExperimentalInterfaces::Yes : ExposeExperimentalInterfaces::No,
        .expose_internals_object = expose_internals_object ? ExposeInternalsObject::Yes : ExposeInternalsObject::No,
        .force_cpu_painting = force_cpu_painting ? ForceCPUPainting::Yes : ForceCPUPainting::No,
        .force_fontconfig = force_fontconfig ? ForceFontconfig::Yes : ForceFontconfig::No,
        .enable_autoplay = enable_autoplay ? EnableAutoplay::Yes : EnableAutoplay::No,
        .collect_garbage_on_every_allocation = collect_garbage_on_every_allocation ? CollectGarbageOnEveryAllocation::Yes : CollectGarbageOnEveryAllocation::No,
        .paint_viewport_scrollbars = disable_scrollbar_painting ? PaintViewportScrollbars::No : PaintViewportScrollbars::Yes,
        .file_scheme_urls_have_tuple_origins = file_scheme_urls_have_tuple_origins ? FileSchemeUrlsHaveTupleOrigins::Yes : FileSchemeUrlsHaveTupleOrigins::No,
        .default_time_zone = default_time_zone,
        .proxy_autoconfig_url = proxy_autoconfig_url.map([](auto value) { return value.to_byte_string(); }),
    };
    return {};
}

ErrorOr<void> Application::initialize(Main::Arguments const& arguments)
{
    TRY(handle_attached_debugger());
    if (auto result = reload_site_compatibility_data(); result.is_error())
        warnln("\033[31;1mUnable to load site compatibility data:\033[0m {}", result.error());
    m_arguments = arguments;

    BrowserArguments parsed_arguments;
    Core::ArgsParser args_parser;
    parsed_arguments.add_options(args_parser);
    create_platform_arguments(args_parser);
    args_parser.parse(m_arguments);
    if (parsed_arguments.private_window && !parsed_arguments.new_window)
        return Error::from_string_literal("--private requires --new-window");

    m_stats_log = TRY(Core::StatsLog::create(parsed_arguments.stats_log_directory, "ladybird"sv));

    TRY(parsed_arguments.build_options(m_browser_options, m_request_server_options, m_web_content_options));
    m_extension_directories = move(parsed_arguments.extension_directories);
    m_extension_ids_to_forget = move(parsed_arguments.extension_ids_to_forget);
    m_explicit_content_blocker_list_paths = move(parsed_arguments.content_blocker_list_paths);

    create_platform_options(m_browser_options, m_request_server_options, m_web_content_options);
    TRY(create_profile(parsed_arguments.profile_name, parsed_arguments.profile_path, parsed_arguments.temporary_profile));

    // Browsers launched by WebDriver are driven directly and must never join an existing browser process. A browser
    // that logs process statistics must not join one either, since that browser would not sample them.
    bool coordinate_browser_process = !parsed_arguments.headless_mode.has_value() && !parsed_arguments.webdriver_browser_endpoint.has_value() && !m_stats_log && should_coordinate_browser_process();

    // Synchronous IPC used to forward URLs to an existing browser process requires an event loop.
    if (coordinate_browser_process)
        m_event_loop = &create_platform_event_loop();

    auto profile_identity = Profile::routing_identifier(profile().paths().identity);
    create_mach_port_server(profile_identity);

    m_browser_process = make<BrowserProcess>();
    if (coordinate_browser_process) {
        auto replace_from_before = parsed_arguments.replace_browser_from_before.map([](auto milliseconds) { return UnixDateTime::from_milliseconds_since_epoch(milliseconds); });
        auto disposition = TRY(m_browser_process->connect(m_browser_options.raw_urls, m_browser_options.new_window, profile().paths().runtime, profile_identity, ui_process_id(), replace_from_before));
        if (disposition != BrowserProcess::ProcessDisposition::ContinueMainProcess) {
            // NB: Only a browser that starts loads or forgets extensions, and the one that runs already has.
            if (!m_extension_directories.is_empty() || !m_extension_ids_to_forget.is_empty())
                warnln("A browser is already running with this profile, so --load-extension and --forget-extension are ignored");
            m_should_exit_after_profile_coordination = true;
            m_browser_is_unresponsive = disposition == BrowserProcess::ProcessDisposition::BrowserIsUnresponsive;
            return {};
        }
    }

    // Reports belong to the profile they came from, whose own setting decides what happens to them.
    CrashReport::set_sandbox_is_disabled(m_browser_options.disable_sandbox);
    auto& crash_report_store = CrashReportStore::the();
    crash_report_store.set_directory(LexicalPath::join(profile().paths().data, "CrashReports"sv).string());
    if (captures_browser_crashes()) {
        if (auto result = crash_report_store.initialize_browser_crash_handler(); result.is_error())
            warnln("Could not prepare Browser crash reporting: {}", result.error());
    }

    // Test results must not depend on the languages of the machine running the tests.
    auto platform_languages = m_web_content_options.is_test_mode == IsTestMode::Yes ? Vector<String> {} : platform_preferred_languages();

    m_settings = adopt_own(*new Settings(Settings::create(LexicalPath::join(profile().paths().config, "Settings.json"sv).string(), platform_languages)));
    // A browser that crashed left a report that was recovered before the settings were read.
    if (m_settings->crash_report_sending() == CrashReportSending::NeverSend)
        CrashReportOutbox::the().discard_all();

    if (m_web_content_options.is_test_mode == IsTestMode::Yes) {
        TRY(m_settings->complete_first_run());
        m_settings->set_background_networking_enabled(false);
        m_settings->set_content_blocker_enabled(true);
    }

    m_browser_options.urls = sanitize_urls(m_browser_options.raw_urls);
    m_request_server_options.cache_path = profile().paths().cache;
    m_web_content_options.cache_path = profile().paths().cache;

    m_content_blocker_lists_directory = LexicalPath::join(profile().paths().data, "ContentBlocking/Lists"sv).string();
    rebuild_content_blocker_list_paths();

    if (m_browser_options.raw_urls.is_empty() && !m_settings->first_run_complete() && !m_browser_options.headless_mode.has_value()
        && !m_browser_options.webdriver_browser_endpoint.has_value() && m_browser_options.new_window != NewWindow::Private) {
        m_browser_options.urls = { URL::about_welcome() };
    }

    m_font_service = Gfx::FontService::create(m_browser_options.additional_font_directories);

    // Test mode implies experimental interfaces and internals object are exposed and the Skia CPU backend is used.
    if (m_web_content_options.is_test_mode == IsTestMode::Yes) {
        m_web_content_options.expose_experimental_interfaces = ExposeExperimentalInterfaces::Yes;
        m_web_content_options.expose_internals_object = ExposeInternalsObject::Yes;
        m_web_content_options.force_cpu_painting = ForceCPUPainting::Yes;
    }

    m_feature_overrides.disabled = move(parsed_arguments.disabled_features);
    m_feature_overrides.force_enabled = move(parsed_arguments.force_enabled_features);
    if (m_web_content_options.force_cpu_painting == ForceCPUPainting::Yes)
        m_feature_overrides.disabled.set(PlatformFeatures::Feature::GpuPainting);
    // Test results must not depend on the machine's GPU.
    if (m_web_content_options.is_test_mode == IsTestMode::Yes)
        m_feature_overrides.force_enabled.clear();

    if (m_web_content_options.file_scheme_urls_have_tuple_origins == FileSchemeUrlsHaveTupleOrigins::Yes)
        URL::set_file_scheme_urls_have_tuple_origins();

    if (auto result = load_content_blocker_lists(); result.is_error()) {
        warnln("\033[31;1mUnable to load all content blocker lists:\033[0m {}", result.error());
        warnln("    Configured lists: {}", m_browser_options.content_blocker_list_paths);
    }

    if (!m_event_loop)
        m_event_loop = &create_platform_event_loop();
    if (captures_browser_crashes())
        CrashReportOutbox::the().start_removing_expired_reports();

    if (m_stats_log)
        m_stats_log->start_sampling();
    TRY(launch_services());

    initialize_page_options();
    // NB: A browser that does not coordinate with the others of its profile, as a headless one, may run next to the one
    //     that owns the profile.
    initialize_extensions(coordinate_browser_process ? ProfileOwnership::Owner : ProfileOwnership::NotOwner);

    // NB: These make requests, which are to use the proxies that extensions set.
    if (m_browser_options.enable_content_blocker == EnableContentBlocker::Yes) {
        m_content_blocker_list_update_timer = Core::Timer::create_repeating(AK::Duration::from_seconds(24 * 60 * 60), [this] {
            start_content_blocker_list_update(ContentBlockerListUpdateTrigger::Automatic);
        });
        m_content_blocker_list_update_timer->start();
        start_content_blocker_list_update(ContentBlockerListUpdateTrigger::Automatic);
    }

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    // Every profile of this installation shares when it last checked for updates. A temporary profile only checks when
    // the user asks it to.
    if (!m_browser_options.headless_mode.has_value() && !m_browser_options.webdriver_browser_endpoint.has_value()) {
        m_update_checker = make<UpdateChecker>(LexicalPath::join(m_instance_data_directory, "UpdateCheck.json"sv).string());
        m_update_checker->on_result = [this](UpdateCheckResult const& result, UpdateCheckTrigger trigger) {
            display_update_check_result(result, trigger);
        };
        m_update_checker->on_download_finished = [this](String const& version, UpdateDownloadResult result, ByteString path) {
            finish_update_download(version, result, move(path));
        };
        if (!profile().is_temporary())
            m_update_checker->start();
    }
#endif

    return {};
}

// NB: Extensions are loaded before any tab opens, so that they are there for the first document of every tab.
void Application::initialize_extensions(ProfileOwnership ownership)
{
    auto ui_locale = m_settings->languages().is_empty() ? "en-US"_string : m_settings->languages().first();
    auto uuids_path = LexicalPath::join(profile().paths().data, "Extensions"sv, "ExtensionUUIDs.json"sv).string();
    m_extension_registry = make<ExtensionRegistry>(move(uuids_path), ui_locale);
    m_webrtc_may_use_network = webrtc_may_use_network();
    m_extension_registry->reserve_browser_shortcuts(browser_shortcuts());
    m_extension_registry->set_allow_unsigned(settings().config_variable_as_bool(ConfigVariableID::AllowUnsignedExtensions));

    // NB: An installed extension never stops the browser from starting. One that cannot load is skipped. The ones that
    //     the user removed are deleted here, before any extension loads.
    for (auto const& warning : m_extension_registry->take_installed_warnings())
        warnln("\033[31;1mInstalled extensions:\033[0m {}", warning);
    Vector<String> warnings;
    auto installed_ids = m_extension_registry->prepare_installed_for_start(ownership, warnings);
    for (auto const& warning : warnings)
        warnln("\033[31;1mInstalled extensions:\033[0m {}", warning);

    for (auto const& id : m_extension_ids_to_forget) {
        if (auto result = m_extension_registry->forget(id); result.is_error()) {
            warnln("\033[31;1mUnable to forget the extension with the ID {}:\033[0m {}", id, result.error());
            continue;
        }
        outln("Forgot the extension with the ID {}", id);
    }
    // NB: Site data that no extension's UUID owns is what a browser that stopped, or a store that failed, left of a
    //     forgotten UUID. Only the browser that owns the profile has its stores on disk to look in.
    if (ownership == ProfileOwnership::Owner) {
        auto [first, end] = ExtensionRegistry::storage_key_range();
        Vector<String> storage_keys;
        auto& session = *m_default_session;
        storage_keys.extend(session.storage_jar->storage_keys_in_range(first, end));
        if (session.file_system_store)
            storage_keys.extend(session.file_system_store->storage_keys_in_range(first, end));
        if (session.indexed_db_store)
            storage_keys.extend(session.indexed_db_store->storage_keys_in_range(first, end));
        if (session.service_worker_store)
            storage_keys.extend(session.service_worker_store->storage_keys_in_range(first, end));
        m_extension_registry->find_orphaned_origins(storage_keys);
    }
    clear_site_data_of_forgotten_extensions();

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onStartup
    TemporaryChange loads_at_start { m_loads_extensions_at_start, true };
    for (auto const& directory : m_extension_directories) {
        auto absolute_directory = FileSystem::absolute_path(directory);
        if (absolute_directory.is_error()) {
            warnln("\033[31;1mUnable to load the extension in {}:\033[0m {}", directory, absolute_directory.error());
            continue;
        }
        if (auto result = load_extension(absolute_directory.value()); result.is_error())
            warnln("\033[31;1mUnable to load the extension in {}:\033[0m {}", directory, result.error());
    }

    for (auto const& id : installed_ids) {
        auto extension = m_extension_registry->load_installed(id);
        if (extension.is_error()) {
            warnln("\033[31;1mUnable to load the installed extension {}:\033[0m {}", id, extension.error().detail);
            continue;
        }
        did_load_extension(extension.value());
    }
}

// Use the same ExtensionInfo as management.get(), including for disabled packages. Take the snapshot
// before removal, while the registry still knows about the extension.
static Optional<JsonObject> management_info(StringView id)
{
    auto& registry = Application::extension_registry();
    for (auto const& observer : registry.extensions()) {
        if (!observer->is_loaded() || observer->id() == id || !observer->has_api_permission("management"sv))
            continue;
        JsonArray arguments;
        arguments.must_append(MUST(String::from_utf8(id)));
        auto answer = registry.management_request(*observer, "get"sv, arguments.serialized());
        if (answer.error.has_value())
            return {};
        auto info = JsonValue::from_string(answer.result_json);
        if (!info.is_error() && info.value().is_object())
            return move(info.release_value().as_object());
        break;
    }
    return {};
}

static void fire_management_event(String const& name, Optional<JsonObject> info)
{
    if (!info.has_value())
        return;
    auto id = info->get_string("id"sv).value();
    JsonArray arguments;
    arguments.must_append(info.release_value());
    auto json = arguments.serialized();
    for (auto const& observer : Application::extension_registry().extensions()) {
        if (!observer->is_loaded() || observer->id() == id || !observer->has_api_permission("management"sv))
            continue;
        WebContentPage::for_each_extension_document(*observer, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, name, json); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

ErrorOr<NonnullRefPtr<Extension>, String> Application::load_extension(StringView directory)
{
    auto extension = TRY(m_extension_registry->load(directory));
    did_load_extension(extension, ExtensionLoadEvent::Installed);
    return extension;
}

ErrorOr<NonnullRefPtr<Extension>, String> Application::load_extension_with_new_id_for_testing(StringView directory)
{
    auto extension = TRY(m_extension_registry->load_with_new_id_for_testing(directory));
    did_load_extension(extension, ExtensionLoadEvent::Installed);
    return extension;
}

ErrorOr<void, String> Application::disable_extension(StringView id)
{
    // Capture the manifest while the extension is still loaded.
    auto info = management_info(id);
    TRY(unload_extension(id));
    if (info.has_value()) {
        info->set("enabled"sv, false);
        info->set("disabledReason"sv, "unknown"sv);
        fire_management_event("management.onDisabled"_string, move(info));
    }
    return {};
}

ErrorOr<void, String> Application::enable_extension_for_testing(StringView id)
{
    auto extension = TRY(m_extension_registry->load_again(id));
    did_load_extension(extension, ExtensionLoadEvent::Enabled);
    return {};
}

ErrorOr<void, String> Application::unload_extension(StringView id)
{
    auto extension = m_extension_registry->find_by_id(id);
    if (!extension)
        return MUST(String::formatted("No extension with the ID {} is loaded", id));
    auto uuid = extension->uuid();
    m_extensions_held_from_start_for_testing.remove(extension->id());

    // NB: The pages of the extension close, as the extension is gone: its popups, and the tabs that show its pages. Its
    //     background page closes as the registry forgets it.
    Vector<u64> popups_to_close;
    for (auto const& [owner_view_id, popup] : m_extension_popups) {
        if (popup->extension_id() == id)
            popups_to_close.append(owner_view_id);
    }
    Vector<WeakPtr<ViewImplementation>> tabs_to_close;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        auto url = view.url();
        if (view.is_exposed_to_webdriver() && URL::is_extension_scheme(url.scheme()) && url.host().has_value() && url.serialized_host() == uuid)
            tabs_to_close.append(view.make_weak_ptr());
        return IterationDecision::Continue;
    });

    // NB: What waits for the extension fails before its pages go away, as a page that closes would settle some of it as
    //     if it had been answered.
    ExtensionIdentity::cancel_for_extension(uuid);
    NotificationManager::the().close_extension_notifications(*extension);
    ExtensionPlaces::extension_did_unload(*extension);
    ExtensionPorts::extension_did_unload(uuid);
    WebContentPage::extension_did_unload(uuid);
    deny_extension_permission_prompts_if([&](auto const& pending) { return pending.extension == extension; });
    // NB: A frame of the extension in a page of another origin stays, and the process that hosts it no longer acts with
    //     the permissions of the extension.
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.is_open()) {
            client.async_extension_did_unload(extension->load_serial(), client.hosted_extension_uuid() == uuid);
            if (extension->user_script_serial())
                client.async_extension_did_unload(extension->user_script_serial(), false);
        }
        return IterationDecision::Continue;
    });
    ExtensionWebRequests::extension_did_unload(*extension);
    ExtensionContentScripts::extension_did_unload(*extension);
    ExtensionWebNavigation::extension_did_unload(*extension);
    ExtensionDownloads::extension_did_unload(uuid);
    for (auto owner_view_id : popups_to_close)
        close_extension_popup(owner_view_id);
    m_extension_sidebars_to_open_on_activation.remove_all_matching([&](auto, auto const& extension_id) { return extension_id == id; });
    for (auto view_id : m_extension_sidebars.keys()) {
        if (m_extension_sidebars.get(view_id).value()->extension_id() == id)
            close_extension_sidebar_view(view_id);
    }
    CanonicalBrowsingContextGroup::extension_did_unload(extension->base_url().origin());
    m_extension_registry->unload(*extension);
    // NB: The settings that the extension controlled go back to what they were without it.
    extension_settings_may_have_changed();
    ExtensionWebRequests::listeners_may_have_changed();
    ExtensionWebRequests::hold_may_have_ended();
    // NB: A page of the extension cannot keep its tab open, with a beforeunload handler or with a script that does not
    //     stop, as it could no longer work. The tab goes at once, and its page closes without a prompt to unload, or is
    //     made to exit after a while.
    for (auto const& view : tabs_to_close) {
        if (!view)
            continue;
        view->prepare_for_close_without_prompting()();
        if (view && view->on_close)
            view->on_close();
    }
    extensions_did_change();
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_manifests#manifest_location
// The directories in which Firefox looks for the manifests of native messaging hosts.
//
// Ladybird looks in these after its own directory. It runs the extensions of Firefox, and an application that works
// with one of them has a manifest here once the user has set it up for Firefox, with the IDs of the same extensions.
// Few applications know of Ladybird's directory, and with these theirs work in Ladybird without another step.
static Vector<ByteString> firefox_native_messaging_host_directories()
{
    Vector<ByteString> directories;
#if defined(AK_OS_MACOS)
    directories.append(ByteString::formatted("{}/Library/Application Support/Mozilla/NativeMessagingHosts", Core::StandardPaths::home_directory()));
    directories.append("/Library/Application Support/Mozilla/NativeMessagingHosts"sv);
#elif defined(AK_OS_WINDOWS)
    // FIXME: Find the manifests that the registry names, under Software\Mozilla\NativeMessagingHosts.
#else
    directories.append(ByteString::formatted("{}/mozilla/native-messaging-hosts", Core::StandardPaths::config_directory()));
    directories.append(ByteString::formatted("{}/.mozilla/native-messaging-hosts", Core::StandardPaths::home_directory()));
    directories.append("/usr/lib/mozilla/native-messaging-hosts"sv);
    directories.append("/usr/lib64/mozilla/native-messaging-hosts"sv);
#endif
    return directories;
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_manifests#native_messaging_manifests
// The directories with the manifests of native messaging hosts, in the order in which a host is looked for. The
// manifest of a host is the file with the name of the host and ".json", and a host is that of the first directory
// whose manifest allows the extension.
//
// The first is Ladybird's own directory, which is where an application that supports Ladybird puts its manifest:
//
//     macOS    ~/Library/Application Support/Ladybird/NativeMessagingHosts
//     Windows  %APPDATA%\Ladybird\NativeMessagingHosts
//     others   $XDG_CONFIG_HOME/Ladybird/NativeMessagingHosts, where $XDG_CONFIG_HOME is ~/.config if not set
//
// The manifest is one for Firefox, whose extensions Ladybird runs: "allowed_extensions" has the IDs of the extensions
// that may start the host. Having a directory of its own lets an application support Ladybird apart from Firefox, and
// lets the user choose a host for Ladybird alone, as what is here goes before what Firefox has.
Vector<ByteString> Application::native_messaging_host_directories() const
{
    // FIXME: In a Flatpak, the sandbox keeps the browser from finding and starting applications outside of it.

#if defined(AK_OS_MACOS)
    auto root = Core::StandardPaths::user_data_directory();
#else
    auto root = Core::StandardPaths::config_directory();
#endif
    Vector<ByteString> directories;
    directories.append(LexicalPath::join(root, "Ladybird"sv, "NativeMessagingHosts"sv).string());
    directories.extend(firefox_native_messaging_host_directories());
    return directories;
}

ErrorOr<void, String> Application::reload_extension(StringView id)
{
    ScopeGuard update_pages = [] { ExtensionsUI::installed_extensions_changed(); };
    ExtensionWebRequests::KeepListenedEvents keep_listened_events;
    ScopeGuard update_proxies = [this] { update_proxy_configuration_set_by_extension(); };
    TemporaryChange loads_again { m_extension_loads_again, true };
    TRY(unload_extension(id));
    auto extension = m_extension_registry->load_again(id);
    if (extension.is_error()) {
        // NB: The extension stays unloaded, as a broken manifest would leave it after a restart.
        warnln("Unable to load the extension {} again: {}", id, extension.error());
        return extension.release_error();
    }
    did_load_extension(extension.value(), ExtensionLoadEvent::Installed);
    return {};
}

ErrorOr<void, String> Application::restart_extension_as_at_browser_start_for_testing(StringView id)
{
    TRY(unload_extension(id));
    auto extension = m_extension_registry->load_again(id);
    if (extension.is_error())
        return extension.release_error();
    m_extensions_held_from_start_for_testing.set(extension.value()->id());
    TemporaryChange loads_at_start { m_loads_extensions_at_start, true };
    did_load_extension(extension.value());
    return {};
}

ErrorOr<NonnullRefPtr<Extension>, String> Application::forget_extension_and_load_again_for_testing(StringView id)
{
    auto extension = m_extension_registry->find_by_id(id);
    if (!extension)
        return MUST(String::formatted("No extension with the ID {} is loaded", id));
    auto uuid = extension->uuid();
    auto info = management_info(id);
    TRY(unload_extension(id));
    auto forgotten = m_extension_registry->forget(id);
    clear_site_data_of_forgotten_extensions();
    if (forgotten.is_error())
        return forgotten.release_error();
    fire_management_event("management.onUninstalled"_string, move(info));
    TRY(m_extension_registry->pin_uuid_for_testing(id, uuid));
    auto loaded = TRY(m_extension_registry->load_again(id));
    did_load_extension(loaded, ExtensionLoadEvent::Installed);
    return loaded;
}

ErrorOr<void, String> Application::start_extension_background_page_for_testing(StringView id)
{
    auto extension = m_extension_registry->find_by_id(id);
    if (!extension || !m_extensions_held_from_start_for_testing.remove(extension->id()) || !extension->background_page())
        return "No loaded extension with the ID waits to start its background page"_string;
    extension->background_page()->start();
    return {};
}

void Application::did_load_extension(NonnullRefPtr<Extension> const& extension, ExtensionLoadEvent event)
{
    // NB: An extension that loads again sets the URL anew, if it sets one.
    m_uninstall_urls_of_removed_extensions.remove(extension->id());
    extension_settings_may_have_changed();
    ExtensionTabs::extension_did_load(*extension);
    ExtensionWebNavigation::extension_did_load(*extension);
    if (extension->background_page_url().has_value()) {
        // NB: As other browsers do, the blocking webRequest listeners of the last session hold the requests they match
        //     while the extension starts with the browser, so that none goes out unfiltered before its background page
        //     added them again. Those that choose proxies also do when the extension loads again later.
        m_extension_registry->prime_web_request_listeners(*extension, m_loads_extensions_at_start ? ExtensionRegistry::OnlyThoseOfProxies::No : ExtensionRegistry::OnlyThoseOfProxies::Yes);
        // NB: An extension that is installed as the browser starts is told of its install, not of the start.
        extension->set_background_page(ExtensionBackgroundPage::create(extension, m_loads_extensions_at_start && !extension->is_new_to_profile()));
        // NB: The browser may still be starting, so the page opens once the event loop runs.
        if (!m_extensions_held_from_start_for_testing.contains(extension->id())) {
            Core::deferred_invoke([extension] {
                if (auto* background_page = extension->background_page())
                    background_page->start();
            });
        }
    } else if (extension->is_new_to_profile() || extension->previous_version().has_value()) {
        // NB: An extension without a background page has nothing to tell of its install or update.
        m_extension_registry->did_deliver_install_event(*extension);
    }
    ExtensionWebRequests::listeners_may_have_changed();
    extensions_did_change();
    if (m_loads_extensions_at_start)
        return;
    if (event == ExtensionLoadEvent::Installed)
        fire_management_event("management.onInstalled"_string, management_info(extension->id()));
    else if (event == ExtensionLoadEvent::Enabled)
        fire_management_event("management.onEnabled"_string, management_info(extension->id()));
}

// NB: The user is told what went wrong in one short sentence. The details, which may name paths and IDs, go to the
//     terminal.
static void show_extension_error(Application& application, String const& title, ExtensionError const& error)
{
    warnln("{}: {}", title, error.detail);
    application.show_extension_notice(title, error.message);
}

void Application::begin_extension_install(StringView source, ExtensionInstallSource type)
{
    auto prompt = m_extension_registry->begin_install(source, type == ExtensionInstallSource::Installed);
    if (prompt.is_error()) {
        if (type == ExtensionInstallSource::Installed)
            ExtensionsUI::installed_extensions_changed();
        show_extension_error(*this, "Couldn’t install extension"_string, prompt.error());
        return;
    }
    show_extension_install_prompt(prompt.value());
}

void Application::show_extension_install_prompt(ExtensionInstallPrompt const& prompt)
{
    answer_extension_install(prompt.request_id, false);
}

void Application::show_extension_notice(String const& title, String const& text)
{
    warnln("{}: {}", title, text);
}

void Application::show_extension_permission_prompt(ExtensionPermissionPrompt const& prompt)
{
    answer_extension_permission_prompt(prompt.request_id, false);
}

void Application::request_extension_permissions(Extension& extension, WebContentPage& page, ExtensionAPIReply reply, String const& permissions_json)
{
    auto reject = [&](StringView error) {
        reply(MUST(String::from_utf8(error)), {});
    };
    Optional<ExtensionPermissionPrompt> prompt;
    if (!m_extension_registry->permission_prompt(extension, permissions_json, prompt)) {
        reject("The permissions are not valid"sv);
        return;
    }
    if (!prompt.has_value()) {
        if (!extension_permissions_did_change(extension, permissions_json, "permissions.onAdded"sv)) {
            reject("The permissions could not be granted"sv);
            return;
        }
        reply({}, "true"_string);
        return;
    }
    // NB: A prompt whose page closed or whose extension stopped since is answered no first, so that it stops no other.
    deny_extension_permission_prompts_if([](auto const& pending) {
        return (!pending.page->is_open() && !pending.outlives_its_page()) || !pending.extension->is_loaded();
    });
    auto answer_for_testing = m_next_extension_permission_answers_for_testing.take(extension.id());
    auto is_shown = !answer_for_testing.has_value();
    // NB: One prompt shows at a time, so that no extension stacks prompts over another, as one asks the user who
    //     cannot tell which extension asks, and an extension waits for the answer to its prompt before it asks again.
    auto is_open = any_of(m_pending_extension_permission_prompts, [&](auto const& pending) {
        return pending.extension->id() == extension.id() || (is_shown && pending.is_shown);
    });
    if (is_open) {
        reject("Another permission prompt is open"sv);
        return;
    }
    prompt->request_id = m_next_extension_permission_prompt_id++;
    auto* view = page.view_if_exists();
    m_pending_extension_permission_prompts.append({
        .prompt_id = prompt->request_id,
        .extension = extension,
        .page = page,
        .reply = move(reply),
        .permissions_json = permissions_json,
        .is_shown = is_shown,
        .is_of_popup = view && extension_popup_with_view(view->view_id()),
    });
    if (answer_for_testing == ExtensionPermissionAnswerForTesting::Hold)
        return;
    if (answer_for_testing.has_value()) {
        answer_extension_permission_prompt(prompt->request_id, answer_for_testing == ExtensionPermissionAnswerForTesting::Allow);
        return;
    }
    show_extension_permission_prompt(*prompt);
}

void Application::answer_extension_permission_prompt(u64 request_id, bool accepted)
{
    auto index = m_pending_extension_permission_prompts.find_first_index_if([&](auto const& pending) { return pending.prompt_id == request_id; });
    if (!index.has_value())
        return;
    auto pending = m_pending_extension_permission_prompts.take(*index);
    // NB: A popup closes as its prompt takes the focus, and the dialog keeps the user from closing it otherwise, so
    //     the user's answer still applies, as in other browsers. There is no page left to tell.
    if (!pending.page->is_open() && !pending.outlives_its_page())
        return;
    // NB: An extension that stopped meanwhile gets nothing, as one that loads again is another one.
    if (!accepted || !pending.extension->is_loaded()) {
        pending.reply({}, "false"_string);
        return;
    }
    if (!extension_permissions_did_change(*pending.extension, pending.permissions_json, "permissions.onAdded"sv)) {
        pending.reply("The permissions could not be granted"_string, {});
        return;
    }
    pending.reply({}, "true"_string);
}

void Application::deny_extension_permission_prompts_if(Function<bool(PendingExtensionPermissionPrompt const&)> const& condition)
{
    Vector<PendingExtensionPermissionPrompt> denied;
    m_pending_extension_permission_prompts.remove_all_matching([&](auto& pending) {
        if (!condition(pending))
            return false;
        denied.append(move(pending));
        return true;
    });
    for (auto& pending : denied) {
        if (pending.is_shown)
            close_extension_permission_prompt(pending.prompt_id);
        if (pending.page->is_open())
            pending.reply({}, "false"_string);
    }
}

void Application::set_user_scripts_allowed(Badge<ExtensionsUI>, StringView id, bool from_folder, bool allowed)
{
    auto extension = m_extension_registry->find_by_id(id);
    auto folders = m_extension_registry->folder_extensions();
    bool is_folder = any_of(folders, [&](auto const& row) { return row.get_string("id"sv) == id; });
    if (extension && extension->is_loaded() && is_folder == from_folder && extension->manifest_version() == 3
        && extension->has_api_permission("userScripts"sv) != allowed) {
        auto permissions = R"({"permissions":["userScripts"],"origins":[]})"_string;
        if (extension_permissions_did_change(*extension, permissions, allowed ? "permissions.onAdded"sv : "permissions.onRemoved"sv))
            return;
    } else if (!from_folder) {
        m_extension_registry->store_user_scripts_allowed(id, allowed);
    }
    ExtensionsUI::installed_extensions_changed();
}

bool Application::remove_extension_permissions(Extension& extension, String const& permissions_json)
{
    return extension_permissions_did_change(extension, permissions_json, "permissions.onRemoved"sv);
}

void Application::answer_next_extension_permission_prompt_for_testing(String extension_id, StringView answer)
{
    auto value = ExtensionPermissionAnswerForTesting::Deny;
    if (answer == "allow"sv)
        value = ExtensionPermissionAnswerForTesting::Allow;
    else if (answer == "hold"sv)
        value = ExtensionPermissionAnswerForTesting::Hold;
    m_next_extension_permission_answers_for_testing.set(move(extension_id), value);
}

// NB: The Hub decides with the permissions as they are now from here on. The processes of the extension build the API
//     of the pages they create from now on with them too, and the open pages hear of the change and rebuild theirs.
bool Application::extension_permissions_did_change(Extension& extension, String const& permissions_json, StringView event_name)
{
    auto user_script_serial = extension.user_script_serial();
    auto had_user_scripts = extension.has_api_permission("userScripts"sv);
    auto had_side_panel_permission = extension.has_side_panel_permission();
    auto changed = m_extension_registry->change_granted_permissions(extension, permissions_json, event_name == "permissions.onAdded"sv);
    if (changed.is_error())
        return false;
    if (changed.value().is_empty())
        return true;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.is_open() && user_script_serial && !extension.user_script_serial())
            client.async_extension_did_unload(user_script_serial, false);
        if (client.is_open() && client.hosted_extension() == &extension)
            client.async_set_hosted_extension(extension.uuid(), extension.api_bootstrap_json(client.is_private()));
        return IterationDecision::Continue;
    });
    if (user_script_serial && !extension.user_script_serial()) {
        auto context_id = extension.user_script_context_id();
        ExtensionPorts::user_scripts_revoked(context_id);
        WebContentPage::user_scripts_revoked(context_id);
    }
    if (!extension.has_api_permission("identity"sv))
        ExtensionIdentity::cancel_for_extension(extension.uuid());
    if (!extension.has_api_permission("idle"sv))
        ExtensionIdle::permission_revoked(extension);
    if (!extension.has_api_permission("notifications"sv))
        NotificationManager::the().close_extension_notifications(extension);
    if (!extension.has_api_permission("nativeMessaging"sv))
        ExtensionPorts::close_native_ports(extension.uuid(), "The extension no longer has the nativeMessaging permission"sv);
    ExtensionWebRequests::extension_permissions_did_change(extension);
    if (had_user_scripts != extension.has_api_permission("userScripts"sv))
        ExtensionsUI::installed_extensions_changed();
    if (had_side_panel_permission != extension.has_side_panel_permission()) {
        if (!extension.has_sidebar())
            m_extension_sidebars_to_open_on_activation.remove_all_matching([&](auto, auto const& id) { return id == extension.id(); });
        extensions_did_change();
    }
    extension.schedule_alarms();
    // NB: Settings that the extension controlled through a permission it gave up go back.
    extension_settings_may_have_changed();
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/onAdded
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/onRemoved
    // NB: The pages rebuild their API from the bootstrap, so that their namespaces follow the change.
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) {
        auto arguments = MUST(String::formatted("[{},{}]", changed.value(), extension.api_bootstrap_json(page.client().is_private())));
        page.async_deliver_extension_event(id, {}, 0, MUST(String::from_utf8(event_name)), arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return true;
}

void Application::answer_extension_install(u64 request_id, bool accepted)
{
    ExtensionWebRequests::KeepListenedEvents keep_listened_events;
    ScopeGuard update_proxies = [this] { update_proxy_configuration_set_by_extension(); };
    TemporaryChange loads_again { m_extension_loads_again, true };
    auto answer = m_extension_registry->answer_install(request_id, accepted);
    ScopeGuard update_pages = [] { ExtensionsUI::installed_extensions_changed(); };
    if (!answer.is_error() && answer.value().change == InstalledExtensionChange::UnloadNow) {
        auto id = answer.value().id;
        // NB: The extension that the install replaces stops first, and then the install goes on.
        if (auto result = unload_extension(id); result.is_error()) {
            show_extension_error(*this, "Couldn’t install extension"_string, { "The existing copy couldn’t be replaced."_string, result.release_error() });
            return;
        }
        answer = m_extension_registry->answer_install(request_id, accepted);
        if (answer.is_error()) {
            // The registry retains the development source only until the replacement commits.
            if (auto previous = m_extension_registry->load_again(id); !previous.is_error())
                did_load_extension(previous.value());
        }
    }
    clear_site_data_of_forgotten_extensions();
    if (answer.is_error()) {
        show_extension_error(*this, "Couldn’t install extension"_string, answer.error());
        return;
    }
    switch (answer.value().change) {
    case InstalledExtensionChange::Nothing:
        return;
    case InstalledExtensionChange::Done:
        // NB: A new install is always enabled, so this is an update of an extension that the user disabled.
        fire_management_event("management.onInstalled"_string, management_info(answer.value().id));
        show_extension_notice("Extension updated"_string, "It’s still disabled. You can enable it in about:extensions."_string);
        return;
    case InstalledExtensionChange::UnloadNow:
        VERIFY_NOT_REACHED();
    case InstalledExtensionChange::ReplacementBlocked:
        show_extension_notice("Extension installed"_string, "The folder copy couldn’t be replaced. The extension may run after a restart. To retry now, open about:extensions."_string);
        return;
    case InstalledExtensionChange::AtNextStart:
        show_extension_notice("Extension updated"_string, "The new version starts when Ladybird restarts."_string);
        return;
    case InstalledExtensionChange::ReloadNow:
        (void)unload_extension(answer.value().id);
        [[fallthrough]];
    case InstalledExtensionChange::LoadNow:
        load_installed_extension(answer.value().id, "Extension installed, but it couldn’t start"_string, ExtensionLoadEvent::Installed);
        return;
    }
}

void Application::load_installed_extension(StringView id, String const& error_title, ExtensionLoadEvent event)
{
    if (auto extension = m_extension_registry->load_installed(id); extension.is_error())
        show_extension_error(*this, error_title, extension.error());
    else
        did_load_extension(extension.value(), event);
}

void Application::set_installed_extension_enabled(StringView id, bool enabled)
{
    auto change = m_extension_registry->set_installed_enabled(id, enabled);
    ScopeGuard update_pages = [] { ExtensionsUI::installed_extensions_changed(); };
    if (change.is_error()) {
        show_extension_error(*this, enabled ? "Couldn’t enable extension"_string : "Couldn’t disable extension"_string, change.error());
        return;
    }
    if (change.value() == InstalledExtensionChange::LoadNow)
        load_installed_extension(id, "Couldn’t start extension"_string, ExtensionLoadEvent::Enabled);
    else if (change.value() == InstalledExtensionChange::UnloadNow)
        (void)disable_extension(id);
}

void Application::allow_unsigned_extensions_setting_changed(Badge<ApplicationSettingsObserver>)
{
    m_extension_registry->set_allow_unsigned(settings().config_variable_as_bool(ConfigVariableID::AllowUnsignedExtensions));
    ExtensionsUI::installed_extensions_changed();
    // NB: An extension that stops closes its tabs, whose views observe the settings, so that waits until the settings
    //     have told every observer of the change.
    Core::deferred_invoke([this] {
        auto ids = m_extension_registry->disable_blocked_unsigned();
        for (auto const& id : ids)
            (void)disable_extension(id);
        ExtensionsUI::installed_extensions_changed();
    });
}

// NB: As other browsers do, the extension loads again, so that nothing of what it did in private windows stays with it,
//     and it hears of those windows from the start.
ErrorOr<void, String> Application::set_extension_private_browsing_allowed(StringView id, bool allowed)
{
    return did_change_private_browsing_allowed(id, m_extension_registry->set_private_browsing_allowed(id, allowed));
}

ErrorOr<void, String> Application::set_installed_extension_private_browsing_allowed(StringView id, bool allowed)
{
    return did_change_private_browsing_allowed(id, m_extension_registry->set_installed_private_browsing_allowed(id, allowed));
}

ErrorOr<void, String> Application::did_change_private_browsing_allowed(StringView id, ErrorOr<InstalledExtensionChange, String> change)
{
    ScopeGuard update_pages = [] { ExtensionsUI::installed_extensions_changed(); };
    if (change.is_error()) {
        show_extension_error(*this, "Couldn’t save changes"_string, { "Try again."_string, change.error() });
        return change.release_error();
    }
    if (change.value() != InstalledExtensionChange::ReloadNow)
        return {};
    auto result = reload_extension(id);
    if (result.is_error())
        show_extension_error(*this, "Couldn’t restart extension"_string, { "Your change was saved, but the extension stopped."_string, result.error() });
    return result;
}

void Application::remove_installed_extension(StringView id)
{
    ScopeGuard update_pages = [] { ExtensionsUI::installed_extensions_changed(); };
    auto info = management_info(id);
    auto change = m_extension_registry->remove_installed(id);
    // NB: A loaded extension stops first, so that what it keeps can be deleted with it. Only a running extension can
    //     have set the URL to open once it is removed, as in other browsers.
    //     The URL is kept until the removal is done, so that a retry after a failed removal still opens it.
    if (!change.is_error() && change.value() == InstalledExtensionChange::UnloadNow) {
        auto extension = m_extension_registry->find_by_id(id);
        if (auto url = extension ? extension->uninstall_url() : Optional<String> {}; url.has_value())
            m_uninstall_urls_of_removed_extensions.set(MUST(String::from_utf8(id)), url.release_value());
        else
            m_uninstall_urls_of_removed_extensions.remove(id);
        (void)unload_extension(id);
        change = m_extension_registry->remove_installed(id);
    }
    clear_site_data_of_forgotten_extensions();
    if (change.is_error()) {
        show_extension_error(*this, "Couldn’t remove extension"_string, { "Some files couldn’t be deleted."_string, change.release_error() });
        return;
    }
    auto uninstall_url = m_uninstall_urls_of_removed_extensions.take(id);
    // NB: A removal that waits for the next start, as in a browser that does not own the profile, opens nothing.
    if (change.value() != InstalledExtensionChange::Done)
        return;
    fire_management_event("management.onUninstalled"_string, move(info));
    // NB: The Hub checked that the URL is an http or https URL as it was set. The tab is never private.
    auto url = uninstall_url.has_value() ? URL::Parser::basic_parse(*uninstall_url) : Optional<URL::URL> {};
    if (!url.has_value())
        return;
    if (auto view = open_blank_new_tab(Web::HTML::ActivateTab::Yes, nullptr, MayBePrivate::No); view.has_value())
        view->load_from_browser_ui(*url);
}

// NB: Nothing can reach what the pages of a forgotten UUID kept, and an extension that gets the UUID again, as one with
//     a fixed UUID does, must start without it. The extension stopped before its UUID was forgotten; a frame of it that
//     stays in a page of another origin loses its connections as on any clearing of site data.
void Application::clear_site_data_of_forgotten_extensions()
{
    for (auto const& origin_string : m_extension_registry->take_forgotten_origins()) {
        auto url = URL::Parser::basic_parse(origin_string);
        if (!url.has_value())
            continue;
        // NB: A UUID that a loaded extension has is in use, whatever told that it was forgotten.
        if (m_extension_registry->find_by_uuid(url->serialized_host()))
            continue;
        auto storage_key = Web::StorageAPI::obtain_a_storage_key_for_non_storage_purposes(url->origin());
        auto storage_key_string = storage_key.to_string();

        auto clear_session = [&](BrowsingSession& session) {
            session.cookie_jar->delete_all_cookies(*url);
            session.storage_jar->clear_storage_key(Web::StorageAPI::StorageEndpointType::LocalStorage, storage_key_string);
            if (auto& store = session.file_system_store)
                store->clear_storage_key(storage_key_string);
            IndexedDBRegistry::the().clear_site_data_of(session, storage_key_string);
            session.service_worker_registry->clear_site_data_of(storage_key);
        };
        clear_session(*m_default_session);
        if (auto private_session = m_private_session.strong_ref())
            clear_session(*private_session);
        if (auto site = URL::Site::serialize_for_partitioning(url->origin()); site.has_value())
            m_request_server_manager->clear_cache_of_site(*site);

        ViewImplementation::for_each_view([&](ViewImplementation& view) {
            if (view.has_traversable())
                view.traversable().session_storage().clear_storage_key(Web::StorageAPI::StorageEndpointType::SessionStorage, storage_key_string);
            return IterationDecision::Continue;
        });
    }
}

ErrorOr<void> Application::create_profile([[maybe_unused]] Optional<StringView> profile_name, [[maybe_unused]] Optional<StringView> profile_path, [[maybe_unused]] bool temporary_profile)
{
#if !defined(AK_OS_ANDROID)
    ProfileSelection profile_selection { .temporary = temporary_profile };

    if (profile_name.has_value())
        profile_selection.name = profile_name->to_byte_string();
    if (profile_path.has_value())
        profile_selection.path = profile_path->to_byte_string();

    if (m_web_content_options.is_test_mode == IsTestMode::Yes) {
        if (profile_name.has_value() || profile_path.has_value())
            return Error::from_string_literal("Test mode cannot be combined with a persistent profile selector");
        profile_selection.temporary = true;
    }
#endif

    ProfileRoots profile_roots {
        .config = Core::StandardPaths::config_directory(),
        .data = Core::StandardPaths::user_data_directory(),
        .cache = Core::StandardPaths::cache_directory(),
        .runtime = TRY(Core::StandardPaths::runtime_directory()),
        .temporary = Core::StandardPaths::tempfile_directory(),
    };
#if defined(AK_OS_WINDOWS)
    // These StandardPaths values already contain "Ladybird" on Windows. Use their parents as the platform roots for profile layouts.
    profile_roots.data = LexicalPath { profile_roots.data }.parent().string();
    profile_roots.cache = LexicalPath { profile_roots.cache }.parent().string();
#endif

    m_instance_data_directory = LexicalPath::join(profile_roots.data, "Ladybird"sv).string();

#if defined(AK_OS_ANDROID)
    m_profile = TRY(Profile::create_legacy(profile_roots));
#else
    m_profile = TRY(Profile::create(profile_selection, profile_roots));
#endif

    return {};
}

void Application::create_mach_port_server([[maybe_unused]] ByteString const& profile_identity)
{
#if defined(AK_OS_MACOS)
    auto mach_process_name = ByteString::formatted("Ladybird-{}", profile_identity);
    m_mach_port_server = make<IPC::MachBootstrapListener>(mach_server_name_for_process(mach_process_name, Core::System::getpid()));
    set_mach_server_name(m_mach_port_server->server_port_name());

    m_mach_port_server->on_bootstrap_request = [this](IPC::MachBootstrapListener::BootstrapRequest request) {
        auto result = m_transport_bootstrap_server.handle_bootstrap_request(request.pid, move(request.reply_port));
        if (result.is_error()) {
            dbgln("Unable to bootstrap helper process {}: {}", request.pid, result.error());
            return;
        }
        result.release_value().visit(
            [this, pid = request.pid, task_name_port = move(request.task_name_port)](IPC::TransportBootstrapMachServer::ChildTransportHandled) mutable {
                // The child sends its task name port before Process::spawn() returns, so it cannot be added to the process
                // manager yet. Install the port once control returns to the browser event loop.
                VERIFY(m_event_loop);
                m_event_loop->deferred_invoke([this, pid, task_name_port = move(task_name_port)]() mutable {
                    set_process_task_name_port(pid, move(task_name_port));
                });
            },
            [this](IPC::TransportBootstrapMachServer::OnDemandTransport& transport) {
                if (!m_on_browser_process_transport)
                    return;

                VERIFY(m_event_loop);
                m_event_loop->deferred_invoke([this, transport = move(transport.ports)]() mutable {
                    if (!m_on_browser_process_transport)
                        return;
                    auto browser_process_transport = IPC::Transport::create(move(transport.receive_right), move(transport.send_right));
                    if (browser_process_transport.is_error()) {
                        warnln("Unable to accept a Browser process's transport: {}", browser_process_transport.error());
                        return;
                    }
                    m_on_browser_process_transport(browser_process_transport.release_value());
                });
            });
    };
#endif
}

ByteString Application::content_blocker_list_path(StringView identifier) const
{
    return LexicalPath::join(m_content_blocker_lists_directory, ByteString::formatted("{}.txt", identifier)).string();
}

Optional<UnixDateTime> Application::content_blocker_list_last_updated_at(StringView identifier) const
{
    if (auto file_status = Core::File::stat(content_blocker_list_path(identifier)); !file_status.is_error())
        return UnixDateTime::from_seconds_since_epoch(file_status.value().st_mtime);
    return {};
}

void Application::rebuild_content_blocker_list_paths()
{
    m_browser_options.content_blocker_list_paths = m_explicit_content_blocker_list_paths;

    for (auto const& list : m_settings->content_blocker_lists()) {
        auto path = content_blocker_list_path(list.identifier);
        if (list.enabled && FileSystem::is_regular_file(path))
            m_browser_options.content_blocker_list_paths.append(move(path));
    }
}

// A descriptor for an unnamed copy of the bytes that no process can change, not even one that receives the descriptor.
static ErrorOr<IPC::File> create_read_only_file(ReadonlyBytes bytes)
{
#if defined(F_ADD_SEALS) && defined(F_SEAL_GROW) && defined(F_SEAL_SHRINK) && defined(F_SEAL_WRITE) && defined(F_SEAL_SEAL)
    // Written through the descriptor: the write seal fails with EBUSY while any process maps the memory writable.
    auto file = IPC::File::adopt_fd(TRY(Core::System::anon_create(bytes.size(), O_CLOEXEC, Core::System::AllowSealing::Yes)));
    while (!bytes.is_empty())
        bytes = bytes.slice(TRY(Core::System::write(file.fd(), bytes)));
    TRY(Core::System::fcntl(file.fd(), F_ADD_SEALS, F_SEAL_GROW | F_SEAL_SHRINK | F_SEAL_WRITE | F_SEAL_SEAL));
    return file;
#elif defined(AK_OS_WINDOWS)
    return IPC::File::create_immutable(bytes);
#else
    // A descriptor that was opened read-only, for a file that nobody else can open. The pages of a mapped file, unlike
    // those of shared memory, do not count against every process that maps them.
    auto pattern = ByteString::formatted("{}/ladybird-content-blocker-XXXXXX", Core::StandardPaths::tempfile_directory());
    auto pattern_buffer = TRY(ByteBuffer::create_zeroed(pattern.length() + 1));
    pattern.bytes().copy_to(pattern_buffer);
    auto writable_fd = TRY(Core::System::mkstemp({ reinterpret_cast<char*>(pattern_buffer.data()), pattern_buffer.size() }));
    StringView path { pattern_buffer.bytes().trim(pattern.length()) };
    ArmedScopeGuard unlink_path = [&] { (void)Core::System::unlink(path); };
    ScopeGuard close_writable_fd = [&] { (void)Core::System::close(writable_fd); };

    auto file = IPC::File::adopt_fd(TRY(Core::System::open(path, O_RDONLY | O_CLOEXEC)));
    TRY(Core::System::unlink(path));
    unlink_path.disarm();

    while (!bytes.is_empty())
        bytes = bytes.slice(TRY(Core::System::write(writable_fd, bytes)));
    return file;
#endif
}

ErrorOr<bool> Application::load_content_blocker_lists()
{
    auto custom_filters = m_settings->custom_content_blocker_filters();
    if (m_browser_options.content_blocker_list_paths.is_empty() && custom_filters.is_empty()) {
        if (m_content_blocker_list_buffer.has_value() && m_content_blocker_list_buffer->size() == 0)
            return false;
        auto empty_buffer = TRY(Core::AnonymousBuffer::create_with_size(0));
        TRY(install_content_blocker_rules_in_ui_process(nullptr, 0));
        m_content_blocker_list_buffer = move(empty_buffer);
        m_compiled_content_blocker_rules = {};
        m_compiled_content_blocker_rules_size = 0;
        return true;
    }

    Checked<size_t> total_size = 0;
    for (auto const& path : m_browser_options.content_blocker_list_paths) {
        auto file = TRY(Core::File::open(path, Core::File::OpenMode::Read));
        total_size += TRY(file->size());
        total_size += 1;
    }
    total_size += custom_filters.bytes().size();
    total_size += 1;

    if (total_size.has_overflow() || total_size.value() > maximum_combined_content_blocker_list_size)
        return Error::from_string_literal("Content blocker lists are too large");

    auto blocker_list_buffer = TRY(Core::AnonymousBuffer::create_with_size(total_size.value()));
    auto bytes = Bytes { blocker_list_buffer.data<u8>(), blocker_list_buffer.size() };
    size_t offset = 0;

    for (auto const& path : m_browser_options.content_blocker_list_paths) {
        auto file = TRY(Core::File::open(path, Core::File::OpenMode::Read));
        auto file_size = TRY(file->size());
        TRY(file->read_until_filled(bytes.slice(offset, file_size)));
        offset += file_size;
        bytes[offset++] = '\n';
    }
    custom_filters.bytes().copy_to(bytes.slice(offset));
    offset += custom_filters.bytes().size();
    bytes[offset++] = '\n';
    VERIFY(offset == bytes.size());

    if (m_content_blocker_list_buffer.has_value() && m_content_blocker_list_buffer->bytes() == blocker_list_buffer.bytes())
        return false;

    // Compiling the rules is the expensive step. Do it once here, so that every process that uses the rules can map the
    // result and read it in place.
    auto compiled_rules = TRY(Web::ContentBlocker::compile_rules(blocker_list_buffer.bytes()));
    auto compiled_rules_file = TRY(create_read_only_file(compiled_rules));
    TRY(install_content_blocker_rules_in_ui_process(&compiled_rules_file, compiled_rules.size()));

    m_content_blocker_list_buffer = move(blocker_list_buffer);
    m_compiled_content_blocker_rules = move(compiled_rules_file);
    m_compiled_content_blocker_rules_size = compiled_rules.size();
    return true;
}

ErrorOr<void> Application::install_content_blocker_rules_in_ui_process(IPC::File const* compiled_rules_file, u64 compiled_rules_size)
{
    Core::ImmutableBytes compiled_rules;
    if (compiled_rules_file) {
        auto file = TRY(compiled_rules_file->clone());
        compiled_rules = Core::ImmutableBytes::adopt_mapped_file(TRY(Core::MappedFile::map_from_shared_memory(file.take_handle(), "content blocker rules"sv, static_cast<size_t>(compiled_rules_size))));
    }
    return Web::ContentBlocker::the().set_compiled_rules(move(compiled_rules));
}

void Application::send_content_blockers(WebContentClient& client)
{
    Optional<IPC::File> compiled_rules;
    if (m_compiled_content_blocker_rules.has_value()) {
        auto file = m_compiled_content_blocker_rules->clone();
        if (file.is_error()) {
            warnln("Unable to share content blocker rules: {}", file.error());
            return;
        }
        compiled_rules = file.release_value();
    }
    client.async_set_content_blockers(move(compiled_rules), m_compiled_content_blocker_rules_size);
}

HashTable<String> Application::sites_without_content_blocking() const
{
    return m_settings->content_blocker_disabled_sites();
}

void Application::start_content_blocker_list_update(ContentBlockerListUpdateTrigger trigger, Optional<StringView> requested_identifier)
{
    if (trigger == ContentBlockerListUpdateTrigger::Automatic && !m_settings->automatic_filter_list_updates_allowed())
        return;
    if (content_blocker_list_update_in_progress() && !requested_identifier.has_value())
        return;

    for (auto const& list : m_settings->content_blocker_lists()) {
        if (!list.enabled || !list.url.has_value() || (requested_identifier.has_value() && list.identifier != *requested_identifier))
            continue;
        if (m_active_content_blocker_list_update.has_value() && m_active_content_blocker_list_update->identifier == list.identifier)
            continue;
        if (any_of(m_pending_content_blocker_list_updates, [&](auto const& update) { return update.identifier == list.identifier; }))
            continue;
        auto updated_at = content_blocker_list_last_updated_at(list.identifier);
        if (trigger == ContentBlockerListUpdateTrigger::Automatic && updated_at.has_value() && UnixDateTime::now() - *updated_at < AK::Duration::from_seconds(24 * 60 * 60))
            continue;
        m_pending_content_blocker_list_updates.append({ list.identifier, list.name, *list.url, content_blocker_list_path(list.identifier), trigger, list.url->scheme() == "http"sv });
    }

    if (!m_active_content_blocker_list_update.has_value())
        start_next_content_blocker_list_update();
}

void Application::start_next_content_blocker_list_update()
{
    m_pending_content_blocker_list_updates.remove_all_matching([&](auto const& update) {
        auto list = m_settings->content_blocker_list(update.identifier);
        return !list.has_value() || !list->enabled;
    });
    if (m_pending_content_blocker_list_updates.is_empty()) {
        if (exchange(m_content_blocker_list_update_had_success, false))
            apply_content_blocker_settings();
        return;
    }

    m_active_content_blocker_list_update = m_pending_content_blocker_list_updates.take_first();
    auto& update = *m_active_content_blocker_list_update;

    auto request_headers = HTTP::HeaderList::create();
    request_headers->set({ "User-Agent"sv, Web::default_user_agent });

    UIRequestSession session { IsPrivate::No };
    m_content_blocker_list_update_request = session.start_request(
        "GET"sv, update.url, *request_headers, {}, HTTP::CacheMode::NoStore,
        HTTP::Cookie::IncludeCredentials::No);
    if (!m_content_blocker_list_update_request) {
        warnln("Unable to start update request for {}", update.name);
        finish_current_content_blocker_list_update();
        return;
    }

    auto timeout_ms = []() {
        if (auto value = Core::Environment::get("LADYBIRD_CONTENT_BLOCKER_LIST_UPDATE_TIMEOUT_MS"sv); value.has_value()) {
            if (auto parsed = value->to_number<int>(); parsed.has_value() && *parsed > 0)
                return *parsed;
        }

        return 30 * 1000;
    }();

    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(timeout_ms), [this] {
        warnln("Content blocker list download timed out");
        stop_current_content_blocker_list_update_and_continue();
    });
    m_content_blocker_list_update_request->set_stop_callback([timeout] { timeout->stop(); });
    timeout->start();

    m_content_blocker_list_update_request->set_unbuffered_request_callbacks(
        [this](NonnullRefPtr<HTTP::HeaderList> headers, Optional<u32> response_code, Optional<String> const& reason_phrase, Requests::CacheState) {
            if (m_content_blocker_list_update_cancelled)
                return;
            if (response_code.has_value() && Web::Fetch::Infrastructure::is_redirect_status(*response_code)) {
                auto update = *m_active_content_blocker_list_update;
                auto location = headers->get("Location"sv);
                auto url = location.has_value() ? URL::Parser::basic_parse(*location, update.url) : Optional<URL::URL> {};
                if (url.has_value() && (url->scheme() == "https"sv || (url->scheme() == "http"sv && update.may_redirect_to_http)) && update.redirect_count < 20) {
                    // A relative URL has the scheme of the request, which can come from an upgrade.
                    if (auto absolute_url = URL::Parser::basic_parse(*location); absolute_url.has_value() && absolute_url->scheme() == "https"sv)
                        update.may_redirect_to_http = false;
                    update.url = url.release_value();
                    ++update.redirect_count;
                    m_pending_content_blocker_list_updates.prepend(move(update));
                    stop_current_content_blocker_list_update_and_continue();
                    return;
                }
            }
            m_content_blocker_list_update_response_ok = response_code.has_value() && *response_code >= 200 && *response_code < 300;
            if (!m_content_blocker_list_update_response_ok) {
                warnln("Unable to update content blocker list: received HTTP status {} {}", response_code.value_or(0), reason_phrase.value_or(String {}));
                stop_current_content_blocker_list_update_and_continue();
            }
        },
        [this](Requests::ResponseData data) {
            did_receive_content_blocker_list_update_data(data.bytes());
        },
        [this](Core::ImmutableBytes data) {
            did_receive_content_blocker_list_update_data(data.bytes());
        },
        [this, timeout](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> network_error) {
            timeout->stop();
            VERIFY(m_active_content_blocker_list_update.has_value());
            if (network_error.has_value()) {
                warnln("Unable to update content blocker list: {}", Requests::network_error_to_string(*network_error));
            } else if (!m_content_blocker_list_update_cancelled && m_content_blocker_list_update_response_ok) {
                if (auto result = save_content_blocker_list(m_active_content_blocker_list_update->path, m_content_blocker_list_update_payload.bytes()); result.is_error())
                    warnln("Unable to save content blocker list update: {}", result.error());
                else
                    m_content_blocker_list_update_had_success = true;
            }
            finish_current_content_blocker_list_update();
        });
}

void Application::did_receive_content_blocker_list_update_data(ReadonlyBytes data)
{
    if (m_content_blocker_list_update_cancelled)
        return;

    VERIFY(m_content_blocker_list_update_payload.size() <= maximum_content_blocker_list_size);
    if (data.size() > maximum_content_blocker_list_size - m_content_blocker_list_update_payload.size()) {
        warnln("Unable to update content blocker list: response exceeds {} bytes", maximum_content_blocker_list_size);
        stop_current_content_blocker_list_update_and_continue();
        return;
    }

    if (auto result = m_content_blocker_list_update_payload.try_append(data); result.is_error()) {
        warnln("Unable to update content blocker list: {}", result.error());
        stop_current_content_blocker_list_update_and_continue();
    }
}

void Application::stop_current_content_blocker_list_update_and_continue()
{
    if (!m_content_blocker_list_update_request || m_content_blocker_list_update_cancelled)
        return;

    m_content_blocker_list_update_cancelled = true;
    m_content_blocker_list_update_request->stop();
    finish_current_content_blocker_list_update();
}

void Application::finish_current_content_blocker_list_update()
{
    Core::deferred_invoke([this, request = m_content_blocker_list_update_request] {
        if (m_content_blocker_list_update_request != request)
            return;
        m_content_blocker_list_update_request = nullptr;
        m_active_content_blocker_list_update.clear();
        m_content_blocker_list_update_payload.clear();
        m_content_blocker_list_update_response_ok = false;
        m_content_blocker_list_update_cancelled = false;
        start_next_content_blocker_list_update();
    });
}

ErrorOr<void> Application::save_content_blocker_list(ByteString const& path, ReadonlyBytes contents)
{
    TRY(Core::Directory::create(m_content_blocker_lists_directory, Core::Directory::CreateDirectories::Yes));
    auto temporary_path = ByteString::formatted("{}.tmp", path);
    {
        auto file = TRY(Core::File::open(temporary_path, Core::File::OpenMode::Write));
        TRY(file->write_until_depleted(contents));
    }
    return FileSystem::move_file(path, temporary_path);
}

ErrorOr<void> Application::import_local_content_blocker_list(String name, String contents)
{
    if (contents.bytes().size() > maximum_content_blocker_list_size)
        return Error::from_string_literal("Content blocker list exceeds 64 MiB");

    auto identifier = m_settings->add_local_content_blocker_list(name);
    auto result = save_content_blocker_list(content_blocker_list_path(identifier), contents.bytes());
    if (result.is_error()) {
        m_settings->remove_content_blocker_list(identifier);
        return result.release_error();
    }

    apply_content_blocker_settings();
    return {};
}

void Application::remove_content_blocker_list(Badge<SettingsUI>, StringView identifier)
{
    if (!m_settings->remove_content_blocker_list(identifier))
        return;
    m_pending_content_blocker_list_updates.remove_all_matching([&](auto const& update) { return update.identifier == identifier; });
    if (m_active_content_blocker_list_update.has_value() && m_active_content_blocker_list_update->identifier == identifier)
        stop_current_content_blocker_list_update_and_continue();
    (void)FileSystem::remove(content_blocker_list_path(identifier), FileSystem::RecursionMode::Disallowed);
}

void Application::open_url_in_new_tab(URL::URL const& url, Web::HTML::ActivateTab activate_tab, ViewImplementation const* source_view) const
{
    if (auto view = open_blank_new_tab(activate_tab, source_view); view.has_value())
        view->load_from_browser_ui(url);
}

void Application::read_clipboard_text(ClipboardType type, Function<void(Utf16String)> on_read) const
{
    on_read(clipboard_text(type));
}

void Application::read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> on_read) const
{
    on_read(clipboard_item());
}

void Application::open_navigation_in_new_tab(WebContentPage::NavigationFromPage navigation, Web::HTML::ActivateTab activate_tab, ViewImplementation const* source_view) const
{
    if (auto view = open_blank_new_tab(activate_tab, source_view); view.has_value())
        view->load(move(navigation));
}

void Application::open_urls_in_new_tabs(ReadonlySpan<URL::URL> urls) const
{
    for (auto const& url : urls)
        open_url_in_new_tab(url, Web::HTML::ActivateTab::No);
}

ErrorOr<NonnullRefPtr<WebContentClient>> Application::create_web_content_client(BrowsingSession& session, Web::PageId initial_page_id, Optional<Web::HTML::CrossProcessId> navigable_to_adopt, Optional<Web::HTML::CrossProcessId> initial_document_state_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Optional<Web::HTML::SessionHistoryEntryDescriptor> canonical_initial_history_entry, Web::HTML::VisibilityState system_visibility_state)
{
    auto cross_process_id_allocator = allocate_cross_process_id_allocator();
    auto root_navigable_id = navigable_to_adopt.has_value() ? *navigable_to_adopt : allocate_ui_process_cross_process_id();
    if (!initial_document_state_id.has_value())
        initial_document_state_id = allocate_ui_process_cross_process_id();
    auto initial_document_id = allocate_ui_process_cross_process_id();
    auto initial_environment_id = Web::HTML::EnvironmentId::generate();
    // NB: Each process gets its own seed as it is initialized, as a process forked from the zygote shares the state of
    //     every other one.
    auto renderer_seed = Web::HTML::generate_renderer_seed();

    auto client = TRY(WebView::launch_web_content_process(session, initial_page_id, root_navigable_id));
    client->set_initialization_state({}, cross_process_id_allocator.namespace_id, renderer_seed);
    // A process launched while there is no Compositor is connected to it along with every other process once it is up.
    // That goes for a Compositor that died too, whether we know of its death yet or learn of it from this connection.
    if (m_compositor_client && m_compositor_client->is_open()) {
        if (auto result = connect_web_content_to_compositor(*client); result.is_error() && m_compositor_client && m_compositor_client->is_open())
            return result.release_error();
    }

    // A tab's first process creates its traversable from this entry. A process hosting a navigable of an existing tab
    // stands in for the canonical current entry.
    auto initial_history_entry = [&] {
        if (canonical_initial_history_entry.has_value())
            return canonical_initial_history_entry.release_value();
        // The UI process determines the origin of the traversable's first document, which has no creator, before the
        // process creates it.
        auto entry = Web::HTML::create_initial_session_history_entry_descriptor(*initial_document_state_id, allocate_ui_process_cross_process_id(), {}, {});
        entry.document_state.origin = URL::Origin::create_opaque();
        return entry;
    }();
    client->async_initialize(initial_page_id, move(remote_navigables), root_navigable_id, cross_process_id_allocator, renderer_seed, initial_history_entry, initial_document_id, initial_environment_id, system_visibility_state);

    if (!navigable_to_adopt.has_value())
        client->set_initial_top_level_history_entry({}, move(initial_history_entry), initial_document_id, move(initial_environment_id));

    TRY(client->request_server_site_bindings().connect(session));

    m_web_content_clients.set(client);
    return client;
}

ErrorOr<void> Application::reload_site_compatibility_data()
{
    auto data = TRY(load_site_compatibility_data());
    m_site_compatibility_data = move(data);
    Web::set_site_compatibility_data(MUST(Web::SiteCompatibilityData::from_json(m_site_compatibility_data)));

    WebContentClient::for_each_client([&](auto& client) {
        client.async_set_site_compatibility_data(m_site_compatibility_data);
        return IterationDecision::Continue;
    });
    WorkerAgentManager::the().update_site_compatibility_data(m_site_compatibility_data);
    return {};
}

Web::PageId Application::allocate_page_id()
{
    VERIFY(m_next_page_or_compositor_context_id > 0);
    return Web::PageId { m_next_page_or_compositor_context_id++ };
}

Web::HTML::CrossProcessIdAllocator Application::allocate_cross_process_id_allocator()
{
    return Web::HTML::CrossProcessIdAllocator { .namespace_id = m_next_cross_process_id_namespace++ };
}

Web::HTML::CrossProcessId Application::allocate_ui_process_cross_process_id()
{
    return m_ui_process_cross_process_id_allocator.allocate();
}

NonnullRefPtr<BrowsingSession> Application::session_for_new_view(IsPrivate is_private)
{
    if (is_private == IsPrivate::No)
        return *the().m_default_session;

    if (auto session = the().m_private_session.strong_ref())
        return *session;

    auto session = BrowsingSession::create(IsPrivate::Yes);
    // NB: Only the extensions that run in private windows hear of these, see ExtensionCookies. A session that a reset
    //     replaced keeps its views until they are gone, and its cookies are none of the current private session.
    session->cookie_jar->set_on_cookie_change([jar = session->cookie_jar.ptr()](HTTP::Cookie::Cookie const& cookie, CookieChange change) {
        auto current = the().m_private_session.ptr();
        if (!current || current->cookie_jar.ptr() != jar)
            return;
        ExtensionCookies::cookie_did_change(cookie, change, IsPrivate::Yes);
    });
    session->permission_manager = PermissionManager::create_for_private_session(*the().m_default_session->permission_manager);
    session->permission_manager->register_observer(*the().m_permission_manager_observer);
    session->permission_manager->on_deadlines_changed = [] { the().schedule_permission_expiry(); };
    the().m_private_session = session;
    return session;
}

void Application::did_connect_request_server_client(int client_id, BrowsingSession& session, RequestServer::SiteBinding site_binding)
{
    m_request_server_client_sessions.set(client_id, session.make_weak_ptr());
    if (site_binding == RequestServer::SiteBinding::Unrestricted)
        m_unrestricted_request_server_clients.set(client_id);
}

void Application::did_disconnect_request_server_client(int client_id)
{
    m_request_server_client_sessions.remove(client_id);
    m_unrestricted_request_server_clients.remove(client_id);
}

void Application::prompt_for_credentials(ViewImplementation& view, NonnullRefPtr<BrowsingSession> session, Utf16String top_level_site, URL::URL url, ByteString realm, IPC::Reply<Optional<u64>> reply)
{
    if (!view.on_request_authentication)
        return reply({});

    // NB: The view may run the steps before it returns.
    struct AuthenticationRequest : public RefCounted<AuthenticationRequest> {
        Optional<u64> id;
    };
    auto authentication_request = make_ref_counted<AuthenticationRequest>();
    reply.on_cancelled([weak_view = view.make_weak_ptr(), authentication_request] {
        if (weak_view && authentication_request->id.has_value())
            weak_view->cancel_authentication_request(*authentication_request->id);
    });
    authentication_request->id = view.request_authentication(url, ViewImplementation::NavigatesTopLevelTraversable::No, [weak_view = view.make_weak_ptr(), session, top_level_site, url, realm, reply = move(reply)](auto result) mutable {
        result.visit(
            [&](Empty) { reply({}); },
            [&](AuthenticationStore::Credentials& credentials) {
                reply(session->authentication_store.set_credentials(top_level_site, url, realm, move(credentials)));
            },
            [&](ViewImplementation::CredentialsOfAnotherRequest) {
                // The credentials may be for another realm.
                if (auto entry = session->authentication_store.entry_for_realm(top_level_site, url, realm); entry.has_value())
                    reply(entry);
                else if (auto* view = weak_view.ptr())
                    prompt_for_credentials(*view, session, move(top_level_site), move(url), move(realm), move(reply));
                else
                    reply({});
            });
    });
}

bool Application::request_server_client_may_use_cookies_in(int client_id, Optional<HTTP::Cookie::PartitionContext> const& context) const
{
    // NB: The UI process makes requests with cookies only through clients that are bound to a site.
    if (m_unrestricted_request_server_clients.contains(client_id))
        return false;

    // NB: A bound client makes a request without a context for a document under a top-level document with an opaque
    //     origin. That is a third-party context of no site, which has no cookies.
    if (!context.has_value())
        return false;

    auto instance = RequestServerManager::the().instance_for_client(client_id);
    if (instance && instance->has_navigation_client(client_id))
        return instance->navigation_client_may_use_cookies_under(client_id, context->top_level_site);

    bool may_use_cookies = false;
    auto check_bindings = [&](RequestServerSiteBindings& bindings) {
        if (!bindings.has_client(client_id))
            return IterationDecision::Continue;
        may_use_cookies = bindings.may_use_cookies_under(client_id, context->top_level_site);
        return IterationDecision::Break;
    };
    WebContentClient::for_each_client([&](WebContentClient& client) { return check_bindings(client.request_server_site_bindings()); });
    WorkerAgentManager::the().for_each_request_server_site_bindings([&](RequestServerSiteBindings& bindings) { return check_bindings(bindings); });
    return may_use_cookies;
}

Vector<int> Application::request_server_client_ids_for_testing(BrowsingSession const& session) const
{
    Vector<int> client_ids;
    for (auto const& [client_id, client_session] : m_request_server_client_sessions) {
        if (client_session.ptr() == &session)
            client_ids.append(client_id);
    }
    return client_ids;
}

RefPtr<BrowsingSession> Application::session_for_request_server_client(int client_id) const
{
    if (auto it = m_request_server_client_sessions.find(client_id); it != m_request_server_client_sessions.end())
        return it->value.strong_ref();
    return {};
}

WebDriverBrowserConnection* Application::webdriver_browser_connection()
{
    if (!m_browser_options.webdriver_browser_endpoint.has_value() || m_webdriver_browser_connection_failed)
        return nullptr;

    if (!m_webdriver_browser_connection) {
        auto connection = WebDriverBrowserConnection::connect(*m_browser_options.webdriver_browser_endpoint);
        if (connection.is_error()) {
            warnln("Unable to connect the browser to WebDriver: {}", connection.error());
            m_webdriver_browser_connection_failed = true;
            return nullptr;
        }
        m_webdriver_browser_connection = connection.release_value();
    }

    return m_webdriver_browser_connection.ptr();
}

void Application::notify_webdriver_window_created(String const& handle)
{
    if (auto* connection = webdriver_browser_connection())
        connection->async_did_create_window(handle);
}

void Application::notify_webdriver_window_closed(String const& handle)
{
    if (auto* connection = webdriver_browser_connection())
        connection->async_did_close_window(handle);
}

void Application::webdriver_browser_connection_died(Badge<WebDriverBrowserConnection>)
{
    m_webdriver_browser_connection = nullptr;
    m_webdriver_browser_connection_failed = true;
}

void Application::push_webdriver_session_config(ViewImplementation& view)
{
    view.traversable().for_each_hosting_page([&](WebContentPage& page) {
        push_webdriver_session_config(page);
    });
}

void Application::push_webdriver_session_config(WebContentPage& page)
{
    auto const& config = m_webdriver_session_config;
    page.async_set_webdriver_session_config(config.user_prompt_handler, config.page_load_strategy, config.strict_file_interactability, config.timeouts);
}

void Application::update_webdriver_session_config(Badge<WebDriverBrowserConnection>, Function<void(WebDriverSessionConfig&)> update)
{
    update(m_webdriver_session_config);

    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        push_webdriver_session_config(view);
        return IterationDecision::Continue;
    });
}

Optional<u64> Application::webdriver_page_load_timeout() const
{
    Web::WebDriver::TimeoutsConfiguration timeouts;
    (void)Web::WebDriver::json_deserialize_as_a_timeouts_configuration_into(m_webdriver_session_config.timeouts, timeouts);
    return timeouts.page_load_timeout;
}

void Application::complete_webdriver_content_command(u64 command_id, Web::WebDriver::Response response)
{
    if (auto command = m_webdriver_screenshot_commands.find(command_id); command != m_webdriver_screenshot_commands.end()) {
        // A command that failed takes no screenshot.
        if (response.is_error())
            cancel_screenshot(command->value.request_id);
        command->value.response = move(response);
        complete_webdriver_screenshot_command_if_answered(command_id);
        return;
    }

    if (m_webdriver_browser_connection)
        m_webdriver_browser_connection->did_complete_content_command(command_id, move(response));
}

Compositing::ScreenshotRequestId Application::begin_webdriver_screenshot_command(u64 command_id, String name, WebContentPage& page)
{
    if (auto command = m_webdriver_screenshot_commands.take(command_id); command.has_value())
        cancel_screenshot(command->request_id);

    auto request_id = request_screenshot(page, [this, command_id](Optional<Gfx::ShareableBitmap> screenshot) {
        auto command = m_webdriver_screenshot_commands.find(command_id);
        if (command == m_webdriver_screenshot_commands.end())
            return;
        command->value.screenshot = move(screenshot);
        complete_webdriver_screenshot_command_if_answered(command_id);
    });
    m_webdriver_screenshot_commands.set(command_id, { move(name), request_id, {}, {} });
    return request_id;
}

// The process answers with what to make of the screenshot, which the Compositor hands to us alone.
void Application::complete_webdriver_screenshot_command_if_answered(u64 command_id)
{
    auto command = m_webdriver_screenshot_commands.find(command_id);
    VERIFY(command != m_webdriver_screenshot_commands.end());
    auto const& response = command->value.response;
    if (!response.has_value() || (!response->is_error() && !command->value.screenshot.has_value()))
        return;

    auto answered = m_webdriver_screenshot_commands.take(command_id).release_value();
    auto result = [&]() -> Web::WebDriver::Response {
        if (answered.response->is_error())
            return answered.response.release_value();
        auto const& screenshot = answered.screenshot.value();
        if (!screenshot.has_value() || !screenshot->is_valid() || !screenshot->bitmap())
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnableToCaptureScreen, "The compositor did not take the screenshot"sv);
        return Web::WebDriver::complete_screenshot_command(answered.name, *screenshot->bitmap(), answered.response->value());
    }();
    complete_webdriver_content_command(command_id, move(result));
}

void Application::reset_private_browsing_session()
{
    m_file_downloader.discard_private_downloads();
    if (auto session = m_private_session.strong_ref()) {
        // Old views can still have site data while their replacements are already open.
        m_replaced_private_sessions.append(m_private_session);
        ExtensionDownloads::private_session_did_end(session->id());
    }

    // RequestServer answers our own private client with the cookies of the session it was created for, so the next
    // private request made by the UI process needs a client of the new session.

    // NB: Those views own the session until they are deleted, so let go of it here. The private window opened next
    //     starts a new one rather than picking up what this was asked to clear.
    m_private_session.clear();
    settings().forget_private_host_settings();
    WorkerAgentManager::the().remove_private_workers_without_owners();
}

void Application::private_browsing_did_end(BrowsingSession& session)
{
    // A reset may already have replaced this session.
    if (m_private_session.ptr() == &session) {
        m_private_session.clear();
        settings().forget_private_host_settings();
    } else {
        m_replaced_private_sessions.remove_all_matching([&](auto const& previous) { return !previous || previous.ptr() == &session; });
    }
    ExtensionDownloads::private_session_did_end(session.id());
    m_file_downloader.discard_private_downloads(&session);
}

Web::CompositorContextId Application::allocate_compositor_context_id()
{
    VERIFY(m_next_page_or_compositor_context_id > 0);
    return Web::CompositorContextId { m_next_page_or_compositor_context_id++ };
}

template<typename Client>
static bool can_send_compositor_process_ipc(RefPtr<Client> const& compositor_client)
{
    if (!compositor_client)
        return false;
    return compositor_client->is_open();
}

ErrorOr<void> Application::connect_web_content_to_compositor(WebContentClient& web_content_client)
{
    if (web_content_client.compositor_connection_id({}).has_value())
        return {};

    if (!can_send_compositor_process_ipc(m_compositor_client))
        return Error::from_string_literal("Compositor process is not available");

    auto channel = TRY((IPC::create_channel<CompositorWebContentServerEndpoint, CompositorWebContentClientEndpoint>()));
    auto render_clock_channel = TRY((IPC::create_channel<RenderClockServerEndpoint, RenderClockClientEndpoint>()));

    auto web_content_connection_id = m_next_web_content_connection_id++;
    m_compositor_client->async_connect_web_content(web_content_connection_id, channel.first);
    m_compositor_client->async_connect_render_clock(web_content_connection_id, render_clock_channel.first);
    web_content_client.set_compositor_connection_id({}, web_content_connection_id);
    // The process can name the frames of its screenshots to the Compositor once it is handed its end of the connection,
    // so the Compositor is asked for them first.
    for (auto const& [request_id, screenshot] : m_pending_screenshots) {
        if (screenshot.client.ptr() == &web_content_client)
            ask_compositor_for_screenshot(request_id, web_content_connection_id);
    }
    web_content_client.async_connect_to_compositor_process(web_content_connection_id, channel.second, render_clock_channel.second, web_content_client.last_keyboard_dispatch_id());
    return {};
}

bool Application::connect_video_presentation_to_compositor(WebContentClient& web_content_client, IPC::ChannelEnd<VideoPresentationClientEndpoint> compositor_end)
{
    auto compositor_connection_id = web_content_client.compositor_connection_id({});
    if (!compositor_connection_id.has_value() || !can_send_compositor_process_ipc(m_compositor_client))
        return false;
    m_compositor_client->async_connect_video_presentation(*compositor_connection_id, move(compositor_end));
    return true;
}

void Application::connect_worker_to_compositor(WebWorkerClient& worker, IPC::ChannelEnd<CompositorWebContentServerEndpoint> client, IPC::Reply<u64> reply)
{
    if (can_send_compositor_process_ipc(m_compositor_client)) {
        m_compositor_client->async_connect_web_content(m_next_web_content_connection_id++, client);
        reply(m_compositor_generation);
        return;
    }

    m_workers_awaiting_compositor.remove_all_matching([&](auto const& pending) { return !pending.worker || !pending.worker->is_open() || pending.worker.ptr() == &worker; });
    m_workers_awaiting_compositor.append({ worker.make_weak_ptr<WebWorkerClient>(), move(client), move(reply) });
}

void Application::register_compositor_context(WebContentClient& web_content_client, Web::CompositorContextId context_id, Optional<Web::PageId> page_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;

    if (auto result = try_register_compositor_context(web_content_client, context_id, page_id); result.is_error())
        dbgln("Unable to register Compositor context: {}", result.error());
}

ErrorOr<void> Application::try_register_compositor_context(WebContentClient& web_content_client, Web::CompositorContextId context_id, Optional<Web::PageId> page_id)
{
    if (!m_compositor_client)
        return Error::from_string_literal("Compositor process is not available");
    if (!web_content_client.is_open())
        return {};

    auto web_content_connection_id = web_content_client.compositor_connection_id({});
    if (!web_content_connection_id.has_value()) {
        TRY(connect_web_content_to_compositor(web_content_client));
        web_content_connection_id = web_content_client.compositor_connection_id({});
    }
    VERIFY(web_content_connection_id.has_value());

    auto compositor_page_id = page_id.map([](Web::PageId id) { return id.value(); });
    auto result = m_compositor_client->try_create_context(context_id, compositor_page_id, *web_content_connection_id);
    if (result.is_error())
        return Error::from_string_literal("Compositor process disconnected while creating context");

    // A page's context presents its frames to us, and takes its input from us, through our presentation connection.
    if (page_id.has_value() && m_compositor_presentation_client) {
        if (m_compositor_client->try_bind_presentation(context_id, m_compositor_presentation_id).is_error())
            return Error::from_string_literal("Compositor process disconnected while binding context");
    }

    return {};
}

void Application::update_compositor_viewport(Web::CompositorContextId context_id, Gfx::IntSize viewport_size, double device_pixel_ratio, Compositing::WindowResizingInProgress window_resize_in_progress)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_viewport_size_updated(context_id, viewport_size, device_pixel_ratio, window_resize_in_progress);
}

void Application::update_compositor_ui_overlays(Web::CompositorContextId context_id, Compositing::UIOverlays const& overlays)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_set_ui_overlays(context_id, overlays);
}

void Application::update_compositor_high_dynamic_range_surfaces()
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    auto disabled = settings().config_variable_as_bool(ConfigVariableID::DisableHighDynamicRangeSurfaces);
    m_compositor_client->async_set_window_server_may_show_high_dynamic_range(!disabled);
}

void Application::update_compositor_display_metadata(Web::CompositorContextId context_id, Optional<u64> display_id, double refresh_rate, Optional<float> high_dynamic_range_headroom)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_set_display_metadata(context_id, display_id, sanitized_display_refresh_rate(refresh_rate), high_dynamic_range_headroom);
}

void Application::notify_compositor_display_refreshed(u64 display_id, MonotonicTime refresh_time, AK::Duration refresh_interval)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_did_refresh_display(display_id, refresh_time, refresh_interval);
}

void Application::update_compositor_context_visibility(Web::CompositorContextId context_id, Web::HTML::VisibilityState visibility_state)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    auto context_visibility = visibility_state == Web::HTML::VisibilityState::Visible
        ? Compositing::ContextVisibility::Visible
        : Compositing::ContextVisibility::Hidden;
    m_compositor_client->async_set_context_visibility(context_id, context_visibility);
}

void Application::nest_compositor_context(Web::CompositorContextId context_id, Optional<Web::CompositorContextId> parent_context_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_nest_context(context_id, parent_context_id);
}

ErrorOr<Optional<Web::CompositorContextId>> Application::parent_of_compositor_context_for_testing(Web::CompositorContextId context_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return Error::from_string_literal("No Compositor process to ask");
    auto response = m_compositor_client->try_parent_context_for_testing(context_id);
    if (response.is_error())
        return Error::from_string_literal("Compositor process disconnected");
    if (!response.value().context_exists())
        return Error::from_string_literal("No such compositor context");
    return response.value().parent_context_id();
}

Optional<Application::RemoteLayer> Application::create_remote_layer()
{
    if (!m_compositor_presentation_client || !can_send_compositor_process_ipc(m_compositor_client))
        return {};
    VERIFY(m_compositor_client);

    auto remote_layer_id = m_next_remote_layer_id++;
    auto response = m_compositor_client->try_create_remote_layer(m_compositor_presentation_id, remote_layer_id);
    if (response.is_error())
        return {};
    auto host_handle = response.release_value();
    if (host_handle.kind == Compositing::RemoteLayerHostKind::None)
        return {};
#if defined(AK_OS_WINDOWS)
    if (host_handle.kind == Compositing::RemoteLayerHostKind::Win32ChildWindow && !is_window_of_compositor_process(host_handle.id)) {
        dbgln("Ignoring remote layer {}, whose window does not belong to the Compositor", remote_layer_id);
        m_compositor_client->async_destroy_remote_layer(remote_layer_id);
        return {};
    }
#endif
    return RemoteLayer { .id = remote_layer_id, .host_handle = host_handle };
}

#if defined(AK_OS_WINDOWS)
bool Application::is_window_of_compositor_process(u64 window_handle)
{
    DWORD window_process_id = 0;
    if (GetWindowThreadProcessId(reinterpret_cast<HWND>(static_cast<uintptr_t>(window_handle)), &window_process_id) == 0)
        return false;
    bool is_window_of_compositor_process = false;
    m_process_manager->for_each_process([&](Process& process) {
        if (process.type() == ProcessType::Compositor && process.pid() == static_cast<pid_t>(window_process_id))
            is_window_of_compositor_process = true;
    });
    return is_window_of_compositor_process;
}
#endif

void Application::destroy_remote_layer(u64 remote_layer_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_destroy_remote_layer(remote_layer_id);
}

void Application::set_remote_layer_of_context(Web::CompositorContextId context_id, Optional<u64> remote_layer_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_set_remote_layer_of_context(context_id, remote_layer_id);
}

void Application::show_context_in_remote_layer(u64 remote_layer_id, Optional<Web::CompositorContextId> context_id, Compositing::RemoteLayerWaitForFrame wait_for_frame)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_show_context_in_remote_layer(remote_layer_id, context_id, wait_for_frame);
}

void Application::set_remote_layer_fit(u64 remote_layer_id, Optional<Gfx::IntSize> fit_within)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_set_remote_layer_fit(remote_layer_id, fit_within);
}

void Application::begin_synchronized_resize(u64 remote_layer_id, u64 token)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_begin_synchronized_resize(remote_layer_id, token);
}

void Application::await_synchronized_resize_frame(u64 remote_layer_id, u64 token, Gfx::IntSize size, IPC::ReplyCallback<void> on_reply)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_await_synchronized_resize_frame(remote_layer_id, token, size, move(on_reply));
}

void Application::commit_synchronized_resize(u64 remote_layer_id, u64 token, IPC::ReplyCallback<void> on_reply)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_commit_synchronized_resize(remote_layer_id, token, move(on_reply));
}

Compositing::ScreenshotRequestId Application::request_screenshot(WebContentPage& page, Function<void(Optional<Gfx::ShareableBitmap>)> callback, Optional<Web::CompositorContextId> required_context_id, Optional<Gfx::IntSize> required_viewport_size)
{
    auto& web_content_client = page.client();
    auto request_id = Compositing::ScreenshotRequestId { m_next_screenshot_request_id++ };
    m_pending_screenshots.set(request_id, { web_content_client.make_weak_ptr<WebContentClient>(), page.id(), required_context_id, required_viewport_size, move(callback) });
    // A process that is not connected to the Compositor yet has its screenshots asked for once it is.
    if (auto web_content_connection_id = web_content_client.compositor_connection_id({}); web_content_connection_id.has_value())
        ask_compositor_for_screenshot(request_id, *web_content_connection_id);
    return request_id;
}

void Application::ask_compositor_for_screenshot(Compositing::ScreenshotRequestId request_id, i32 web_content_connection_id)
{
    // A Compositor that dies before it answers is asked again once it is replaced.
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    auto request = make<IPC::ReplyScope>();
    auto& pending = m_pending_screenshots.get(request_id).value();
    m_compositor_client->async_take_screenshot(web_content_connection_id, request_id, pending.required_context_id, pending.required_viewport_size, request->track([this, request_id](IPC::ReplyOr<Optional<Gfx::ShareableBitmap>> screenshot) {
        if (!screenshot.is_error())
            did_take_screenshot(request_id, screenshot.release_value());
    }));
    pending.request = move(request);
    (void)m_compositor_client->try_wait_for_earlier_messages();
}

void Application::cancel_screenshot(Compositing::ScreenshotRequestId request_id)
{
    auto screenshot = m_pending_screenshots.take(request_id);
    if (!screenshot.has_value())
        return;
    if (screenshot->client && screenshot->client->is_open())
        screenshot->client->async_screenshot_finished(screenshot->page_id, request_id);
}

void Application::web_content_did_cancel_screenshot(WebContentClient& web_content_client, Compositing::ScreenshotRequestId request_id)
{
    // A process can only cancel the screenshots it was asked for.
    auto screenshot = m_pending_screenshots.get(request_id);
    if (!screenshot.has_value() || screenshot->client.ptr() != &web_content_client)
        return;
    if (auto pending = m_pending_screenshots.take(request_id); pending.has_value())
        pending->callback({});
}

void Application::did_take_screenshot(Compositing::ScreenshotRequestId request_id, Optional<Gfx::ShareableBitmap> screenshot)
{
    auto pending = m_pending_screenshots.take(request_id);
    if (!pending.has_value())
        return;
    // The process waits to tell a Compositor that replaces a lost one of the screenshot until it hears that we have it.
    if (pending->client && pending->client->is_open())
        pending->client->async_screenshot_finished(pending->page_id, request_id);
    pending->callback(move(screenshot));
}

void Application::fail_screenshots_of_closed_web_content_clients()
{
    Vector<Compositing::ScreenshotRequestId> failed_requests;
    for (auto const& [request_id, screenshot] : m_pending_screenshots) {
        if (!screenshot.client || !screenshot.client->is_open())
            failed_requests.append(request_id);
    }
    for (auto request_id : failed_requests)
        did_take_screenshot(request_id, {});
}

void Application::take_frame_snapshot(Web::CompositorContextId context_id, Function<void(Optional<Gfx::ShareableBitmap>)> callback)
{
    if (!m_compositor_presentation_client) {
        callback({});
        return;
    }
    m_compositor_presentation_client->async_take_frame_snapshot(context_id, [callback = move(callback)](IPC::ReplyOr<Optional<Gfx::ShareableBitmap>> snapshot) {
        callback(snapshot.is_error() ? Optional<Gfx::ShareableBitmap> {} : snapshot.release_value());
    });
}

void Application::take_compositor_layer_picture(Web::CompositorContextId context_id, u64 layer_id, u32 maximum_size, Function<void(Optional<Gfx::ShareableBitmap>, Gfx::IntRect)> callback)
{
    if (!m_compositor_presentation_client) {
        callback({}, {});
        return;
    }
    m_compositor_presentation_client->async_take_compositor_layer_picture(context_id, layer_id, maximum_size, [callback = move(callback)](IPC::ReplyOr<Messages::CompositorPresentationServer::TakeCompositorLayerPictureResponse> reply) {
        if (reply.is_error())
            callback({}, {});
        else
            callback(reply.value().picture(), reply.value().rect());
    });
}

void Application::update_compositor_context_presents_from_cpu_memory(Web::CompositorContextId context_id, bool presents_from_cpu_memory)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    VERIFY(m_compositor_client);

    m_compositor_client->async_set_context_presents_from_cpu_memory(context_id, presents_from_cpu_memory);
}

void Application::update_compositor_context_scales_frames_to_fit(Web::CompositorContextId context_id, bool scales_frames_to_fit)
{
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return;
    m_compositor_client->async_set_context_scales_frames_to_fit(context_id, scales_frames_to_fit);
}

bool Application::handle_and_dispatch_key_event_in_compositor(WebContentClient& client, Web::CompositorContextId context_id, u64 dispatch_id, Web::KeyEvent const& event, bool allow_keyboard_scroll)
{
    if (!client.compositor_connection_id({}).has_value() || !can_send_compositor_process_ipc(m_compositor_presentation_client))
        return false;
    VERIFY(m_compositor_presentation_client);

    // Even keys that cannot scroll need a place in the compositor's input stream. Only send the
    // fields used for scrolling, keeping typed text and editing commands in the Hub and WebContent.
    Web::KeyEvent scroll_event { .type = event.type, .id = event.id };
    if (allow_keyboard_scroll) {
        scroll_event.key = event.key;
        scroll_event.modifiers = event.modifiers;
        scroll_event.repeat = event.repeat;
    }
    m_compositor_presentation_client->async_handle_and_dispatch_key_event(context_id, dispatch_id, scroll_event, allow_keyboard_scroll);
    return true;
}

bool Application::handle_and_dispatch_pinch_event_in_compositor(Web::CompositorContextId context_id, Web::PinchEvent const& event)
{
    if (!can_send_compositor_process_ipc(m_compositor_presentation_client))
        return false;
    VERIFY(m_compositor_presentation_client);

    m_compositor_presentation_client->async_handle_and_dispatch_pinch_event(context_id, event);
    return true;
}

bool Application::handle_and_dispatch_mouse_event_in_compositor(Web::CompositorContextId context_id, Web::MouseEvent const& event)
{
    if (!can_send_compositor_process_ipc(m_compositor_presentation_client))
        return false;
    VERIFY(m_compositor_presentation_client);

    m_compositor_presentation_client->async_handle_and_dispatch_mouse_event(context_id, event.clone_without_browser_data());
    return true;
}

void Application::notify_compositor_presented_bitmap_ready_to_paint(Web::CompositorContextId context_id, i32 bitmap_id)
{
    if (!can_send_compositor_process_ipc(m_compositor_presentation_client))
        return;
    VERIFY(m_compositor_presentation_client);

    m_compositor_presentation_client->async_presented_bitmap_ready_to_paint(context_id, bitmap_id);
}

void Application::crash_compositor_process()
{
    if (!can_send_compositor_process_ipc(m_compositor_client)) {
        warnln("Unable to crash Compositor process: process is not available");
        return;
    }
    VERIFY(m_compositor_client);

    m_compositor_client->async_crash();
}

bool Application::tabs_may_share_processes() const
{
    // NB: Tests run side by side, and must not take each other's state with them.
    return m_web_content_options.is_test_mode == IsTestMode::No
        && m_settings->tab_settings().tab_processes != TabProcesses::PerTab;
}

ErrorOr<NonnullRefPtr<WebContentPage>> Application::open_page_for_new_tab(IsPrivate is_private)
{
    if (m_spare_web_content_process && !m_spare_web_content_process->is_open())
        m_spare_web_content_process = nullptr;

    RefPtr<WebContentClient> web_content_client;
    if (is_private == IsPrivate::Yes) {
        web_content_client = TRY(create_web_content_client(session_for_new_view(IsPrivate::Yes), allocate_page_id()));
    } else if (m_spare_web_content_process) {
        web_content_client = m_spare_web_content_process.release_nonnull();
        send_system_time_zone_to(*web_content_client);
        launch_spare_web_content_process();
    } else {
        launch_spare_web_content_process();
        web_content_client = TRY(create_web_content_client(default_session(), allocate_page_id()));
    }
    return web_content_client->open_initial_page_for_new_top_level_traversable();
}

ErrorOr<NonnullRefPtr<WebContentPage>> Application::open_page_for_navigable_in_new_process(CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryDescriptor current_entry, IsPrivate is_private)
{
    auto& traversable = navigable.top_level_traversable();
    auto page_id = allocate_page_id();
    auto document_state_id = current_entry.document_state.id;
    auto client = TRY(create_web_content_client(session_for_new_view(is_private), page_id, navigable.id(), document_state_id, traversable.remote_navigable_graph(), move(current_entry), traversable.system_visibility_state()));
    return client->register_embedded_page(page_id, traversable);
}

// A popup shows a page of its extension, and every page of an extension runs in that extension's process. A new view
// normally starts with an empty document in a newly launched process. For a popup, that process would be dropped as
// soon as the popup's page loads, and the page could not start loading until the process had started. So the
// popup's empty document starts in the extension's process.
Optional<CanonicalTraversable&> Application::create_traversable_for_extension_popup(ViewImplementation const& owner_view, StringView extension_id)
{
    auto extension = extension_registry().find_by_id(extension_id);
    auto process = extension ? WebContentClient::process_hosting_extension({ IsolationKey::Extension { extension->uuid() } }, owner_view.is_private()) : nullptr;
    if (!process)
        return {};
    return process->open_page_for_fresh_top_level_traversable().traversable();
}

// The process of a view's empty document can't host a WebUI, as another page may have run there. So a view that only
// shows a WebUI starts in a process that hosts nothing else, and does not wait for a second one.
Optional<CanonicalTraversable&> Application::create_traversable_for_web_ui(String host, IsPrivate is_private)
{
    auto process = create_web_content_client(session_for_new_view(is_private), allocate_page_id());
    if (process.is_error()) {
        warnln("Unable to launch a process for {}: {}", host, process.error());
        return {};
    }
    process.value()->dedicate_to_web_ui(move(host));
    return process.value()->open_initial_page_for_new_top_level_traversable().traversable();
}

ErrorOr<NonnullRefPtr<WebContentClient>> Application::launch_web_content_process_without_page(BrowsingSession& session)
{
    return create_web_content_client(session, allocate_page_id());
}

bool Application::keeps_spare_web_content_process() const
{
    // Spare WebContent processes inherit the active WebDriver endpoint, but they are not part of the
    // session and can race browser shutdown while bootstrapping.
    if (browser_options().webdriver_browser_endpoint.has_value())
        return false;

    // Disable spare processes when debugging WebContent. Otherwise, it breaks running
    // `gdb attach -p $(pidof ladybird-render)`.
    if (browser_options().debug_helper_processes.contains_slow(ProcessType::WebContent))
        return false;
    // Disable spare processes when profiling WebContent. This reduces callgrind logging we are not interested in.
    if (browser_options().profile_helper_process == ProcessType::WebContent)
        return false;

    return m_settings->tab_settings().keep_spare_web_content_process;
}

void Application::launch_spare_web_content_process()
{
    if (!keeps_spare_web_content_process())
        return;

    if (m_spare_web_content_process || m_has_queued_task_to_launch_spare_web_content_process)
        return;
    m_has_queued_task_to_launch_spare_web_content_process = true;

    Core::deferred_invoke([this]() {
        m_has_queued_task_to_launch_spare_web_content_process = false;
        // NB: The user may have turned spare processes off since the launch was queued.
        if (!keeps_spare_web_content_process())
            return;

        auto web_content_client = create_web_content_client(default_session(), allocate_page_id());
        if (web_content_client.is_error()) {
            dbgln("Unable to create spare web content client: {}", web_content_client.error());
            return;
        }

        m_spare_web_content_process = web_content_client.release_value();
        if (auto process = m_process_manager->find_child(m_spare_web_content_process->child_id()); process.has_value())
            process->set_title("(spare)"_utf16);
    });
}

// DevTools hears of every change to a jar, whoever made it. Each tab whose page keeps its storage in the changed
// bottle hears of it under that tab's own storage host: the host DevTools shows for a page and the key the browser
// keeps the page's storage under are two namings of one origin, and the tab's is the one its storage panel knows.
static void notify_devtools_of_storage_change(StorageJar& jar, StorageChange const& change)
{
    if (change.storage_endpoint == Web::StorageAPI::StorageEndpointType::MediaDeviceIdSalt)
        return;

    DevTools::DevToolsDelegate::StorageChange::Type type;
    switch (change.type) {
    case StorageChange::Type::Set:
        type = change.old_value.has_value() ? DevTools::DevToolsDelegate::StorageChange::Type::Changed : DevTools::DevToolsDelegate::StorageChange::Type::Added;
        break;
    case StorageChange::Type::Removed:
        type = DevTools::DevToolsDelegate::StorageChange::Type::Deleted;
        break;
    case StorageChange::Type::Cleared:
    case StorageChange::Type::Reset:
        type = DevTools::DevToolsDelegate::StorageChange::Type::Cleared;
        break;
    }

    Vector<ViewImplementation&> listening_views;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (!view.has_storage_change_listeners())
            return IterationDecision::Continue;
        auto owns_jar = view.session().storage_jar.ptr() == &jar || (view.has_traversable() && &view.traversable().session_storage() == &jar);
        if (owns_jar)
            listening_views.append(view);
        return IterationDecision::Continue;
    });
    if (listening_views.is_empty())
        return;

    Vector<DevTools::DevToolsDelegate::StorageChange> devtools_changes;
    devtools_changes.append({
        .storage_endpoint = change.storage_endpoint,
        .host = {},
        .type = type,
        .key = change.key.map([](auto const& key) { return key.to_utf8(); }),
    });

    // A reset says only that the bottle changed, not how; DevTools can't be told that, so it hears the bottle emptied
    // and then every item still in it added back.
    if (change.type == StorageChange::Type::Reset) {
        auto items = jar.get_all_items(change.storage_endpoint, change.storage_key);
        for (auto const& item : items.is_error() ? Vector<StorageItem> {} : items.release_value()) {
            devtools_changes.append({
                .storage_endpoint = change.storage_endpoint,
                .host = {},
                .type = DevTools::DevToolsDelegate::StorageChange::Type::Added,
                .key = item.key.to_utf8(),
            });
        }
    }

    for (auto& view : listening_views) {
        auto host = DevTools::storage_host_for_url(view.url());
        if (!host.has_value() || DevTools::storage_key_for_host(*host) != change.storage_key)
            continue;
        for (auto devtools_change : devtools_changes) {
            devtools_change.host = *host;
            view.notify_storage_changed(move(devtools_change));
        }
    }
}

static constexpr auto video_decoder_capabilities_startup_delay = AK::Duration::from_seconds(1);

ErrorOr<void> Application::launch_services()
{
    m_default_session = BrowsingSession::create(IsPrivate::No);
    StorageAreaRegistry::the().on_change_for_devtools = notify_devtools_of_storage_change;

    m_default_session->devtools_site_store = make<DevToolsSiteStore>(LexicalPath::join(profile().paths().config, "DeveloperTools.json"sv).string());
    m_default_session->permission_manager = PermissionManager::create_for_ordinary_session(LexicalPath::join(profile().paths().config, "Permissions.json"sv).string());
    m_permission_manager_observer = make<ApplicationPermissionManagerObserver>();
    m_default_session->permission_manager->register_observer(*m_permission_manager_observer);
    m_default_session->permission_manager->on_deadlines_changed = [this] { schedule_permission_expiry(); };
    update_permission_defaults();
    schedule_permission_expiry();

    m_settings_observer = make<ApplicationSettingsObserver>();

#if defined(AK_OS_WINDOWS)
    m_handle_broker_server = IPC::HandleBrokerServer::create();
    m_helper_output_relay = HelperOutputRelay::create();
#endif
    m_process_manager = make<ProcessManager>();
#if defined(AK_OS_LINUX)
    if (!m_browser_options.headless_mode.has_value() && !m_browser_options.webdriver_browser_endpoint.has_value()) {
        FFI::frame_threads_enable_raising();
        FFI::frame_threads_raise_main_thread(Core::System::getpid());
        if (auto process_id = ui_process_id(); process_id.has_value())
            FFI::frame_threads_raise_main_thread(*process_id);
    }
#endif
    m_process_manager->on_process_exited = [this](Process&& process, Optional<int> exit_status) {
        process_did_exit(move(process), exit_status);
    };
    m_process_manager->on_process_near_memory_limit = [](Process& process, u64) {
        if (process.type() != ProcessType::WebContent)
            return;
        if (auto client = process.client<WebContentClient>())
            client->async_release_memory();
    };
    m_process_manager->on_process_exceeded_memory_limit = [](Process& process, u64) {
        if (process.type() != ProcessType::WebContent)
            return;
        if (auto client = process.client<WebContentClient>())
            client->did_exceed_memory_limit();
    };
    m_process_manager->set_web_content_memory_limit(m_browser_options.web_content_memory_limit_in_bytes.value_or(ProcessManager::default_web_content_memory_limit()));

    // NB: A tab that WebDriver drives, or that runs without a UI, must stay as it is.
    if (!m_browser_options.headless_mode.has_value() && !m_browser_options.webdriver_browser_endpoint.has_value())
        m_tab_discarder = make<TabDiscarder>();

    if (m_browser_options.disable_sql_database == DisableSQLDatabase::No) {
        auto database_path = profile().paths().data;
        auto database = TRY(Database::Database::create(database_path, "Ladybird"sv));
        TRY(database->set_busy_timeout(browsing_database_busy_timeout_ms));

        // The browsing database is shared by several stores, so the decision to fall back is
        // made for the file as a whole: if any store's schema is too new, none of them may
        // modify the file. The check-only preflight never writes, so the file is untouched
        // if any store then has to veto.
        auto cookies_outcome = TRY(CookieJar::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto hsts_outcome = TRY(HSTSStore::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto storage_outcome = TRY(StorageJar::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto downloads_outcome = TRY(DownloadStore::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto indexed_db_outcome = TRY(IndexedDBStore::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto service_workers_outcome = TRY(ServiceWorkerStore::migrate_schema(database, Database::MigrationMode::CheckOnly));

        if (cookies_outcome == Database::MigrationOutcome::Success && hsts_outcome == Database::MigrationOutcome::Success && storage_outcome == Database::MigrationOutcome::Success && downloads_outcome == Database::MigrationOutcome::Success && indexed_db_outcome == Database::MigrationOutcome::Success && service_workers_outcome == Database::MigrationOutcome::Success) {
            // Apply in order, stopping at the first store that finds the database too new
            // (a concurrent process may have migrated it since the preflight).
            cookies_outcome = TRY(CookieJar::migrate_schema(database));
            hsts_outcome = cookies_outcome == Database::MigrationOutcome::Success
                ? TRY(HSTSStore::migrate_schema(database))
                : Database::MigrationOutcome::DatabaseTooNew;
            storage_outcome = hsts_outcome == Database::MigrationOutcome::Success
                ? TRY(StorageJar::migrate_schema(database))
                : Database::MigrationOutcome::DatabaseTooNew;
            downloads_outcome = storage_outcome == Database::MigrationOutcome::Success
                ? TRY(DownloadStore::migrate_schema(database))
                : Database::MigrationOutcome::DatabaseTooNew;
            indexed_db_outcome = downloads_outcome == Database::MigrationOutcome::Success
                ? TRY(IndexedDBStore::migrate_schema(database))
                : Database::MigrationOutcome::DatabaseTooNew;
            service_workers_outcome = indexed_db_outcome == Database::MigrationOutcome::Success
                ? TRY(ServiceWorkerStore::migrate_schema(database))
                : Database::MigrationOutcome::DatabaseTooNew;
        }

        // If any store finds the shared file too new, including a concurrent process migrating it
        // between the preflight and an apply above, none of them may persist this session, even if
        // an earlier store already migrated. Otherwise, we would keep writing to a vetoed database.
        if (cookies_outcome != Database::MigrationOutcome::Success || hsts_outcome != Database::MigrationOutcome::Success || storage_outcome != Database::MigrationOutcome::Success || downloads_outcome != Database::MigrationOutcome::Success || indexed_db_outcome != Database::MigrationOutcome::Success || service_workers_outcome != Database::MigrationOutcome::Success) {
            warnln("Browsing database was created by a newer Ladybird version; cookies, web storage, IndexedDB databases, service worker registrations, caches of the Cache API, HSTS policies and unfinished downloads will not be persisted this session");
            cookies_outcome = Database::MigrationOutcome::DatabaseTooNew;
            hsts_outcome = Database::MigrationOutcome::DatabaseTooNew;
            storage_outcome = Database::MigrationOutcome::DatabaseTooNew;
            downloads_outcome = Database::MigrationOutcome::DatabaseTooNew;
            indexed_db_outcome = Database::MigrationOutcome::DatabaseTooNew;
            service_workers_outcome = Database::MigrationOutcome::DatabaseTooNew;
        }

        // A headless run, a browser that WebDriver drives, and one that logs process statistics never join a browser
        // already running on their profile.
        auto might_share_profile = m_browser_options.headless_mode.has_value() || m_browser_options.webdriver_browser_endpoint.has_value() || m_stats_log;

        if (cookies_outcome == Database::MigrationOutcome::Success) {
            // FIXME: The UI decides which windows to restore after the Hub opens the jar. Account for an explicit
            //        restart and for recovery stopping after repeated crashes.
            auto previous_session_cookies = CookieJar::PreviousSessionCookies::Discard;
            if (might_share_profile)
                previous_session_cookies = CookieJar::PreviousSessionCookies::Ignore;
            else if (m_settings->restore_previous_session())
                previous_session_cookies = CookieJar::PreviousSessionCookies::Restore;
            m_default_session->cookie_jar = TRY(CookieJar::create(database, previous_session_cookies));
        } else {
            m_default_session->cookie_jar = CookieJar::create();
        }

        if (hsts_outcome == Database::MigrationOutcome::Success)
            m_default_session->hsts_store = TRY(HSTSStore::create(database));
        else
            m_default_session->hsts_store = HSTSStore::create();

        if (storage_outcome == Database::MigrationOutcome::Success)
            m_default_session->storage_jar = TRY(StorageJar::create(database));
        else
            m_default_session->storage_jar = StorageJar::create();

        // Backends sharing a profile would overwrite each other's records; potentially shared profiles use memory only.
        if (indexed_db_outcome == Database::MigrationOutcome::Success && !might_share_profile)
            m_default_session->indexed_db_store = TRY(IndexedDBStore::create(database));

        if (service_workers_outcome == Database::MigrationOutcome::Success && !might_share_profile) {
            auto service_worker_directory = LexicalPath::join(profile().paths().data, "ServiceWorkers"sv).string();
            m_default_session->service_worker_store = TRY(ServiceWorkerStore::create(database, service_worker_directory));
            m_default_session->service_worker_cache_store = TRY(ServiceWorkerCacheStore::create(database, service_worker_directory));
            m_default_session->service_worker_registry->load_stored_registrations();
            m_default_session->service_worker_registry->load_stored_caches();
        }

        if (downloads_outcome == Database::MigrationOutcome::Success)
            m_download_store = TRY(DownloadStore::create(database));
        else
            m_download_store = DownloadStore::create_disabled();

        // Recovery rewrites session state, so it must not run on a profile another browser may be using.
        m_persists_sessions = !might_share_profile;
    } else {
        m_default_session->cookie_jar = CookieJar::create();
        m_default_session->hsts_store = HSTSStore::create();
        m_default_session->storage_jar = StorageJar::create();
        m_download_store = DownloadStore::create_disabled();
    }

    m_default_session->cookie_jar->set_lax_allowing_unsafe(m_browser_options.lax_allowing_unsafe_cookies);
    m_default_session->cookie_jar->set_on_cookie_change([](HTTP::Cookie::Cookie const& cookie, CookieChange change) {
        ExtensionCookies::cookie_did_change(cookie, change, IsPrivate::No);
    });

    m_default_session->blob_url_store = make<BlobURLStore>();

    // NB: The entries of the origin private file systems are kept with the profile, unless nothing of it is.
    auto file_system_store = m_browser_options.disable_sql_database == DisableSQLDatabase::No
        ? FileSystemStore::create(LexicalPath::join(profile().paths().data, "FileSystem"sv).string())
        : FileSystemStore::create_temporary();
    // NB: A browser that is already running on the profile has its store, as a headless run finds, for one.
    if (file_system_store.is_error() && m_browser_options.disable_sql_database == DisableSQLDatabase::No)
        file_system_store = FileSystemStore::create_temporary();
    if (file_system_store.is_error())
        warnln("Unable to create the file system store, so pages get no origin private file system: {}", file_system_store.error());
    else
        m_default_session->file_system_store = file_system_store.release_value();

    m_file_downloader.adopt_download_store({}, *m_download_store);

    // A run stopped by one of these signals ends like a quit, rather than like a crash: It saves the session, leaves
    // its windows for the next launch to recover, and records a clean exit.
    if (m_persists_sessions) {
        for (auto signal_number : signals_that_stop_a_run) {
            m_session_signal_handlers.append(Core::EventLoop::register_signal(signal_number, [this](int) {
                quit_for_signal();
            }));
        }
    }
#if defined(LADYBIRD_PGO_GENERATE)
    // The default action of these signals would skip writing the profile at exit.
    else {
        for (auto signal_number : signals_that_stop_a_run) {
            m_session_signal_handlers.append(Core::EventLoop::register_signal(signal_number, [this](int) {
                m_event_loop->quit(0);
            }));
        }
    }
#endif

    // No need to monitor the system time zone if the TZ environment variable is set, as it overrides system preferences.
    if (!Core::Environment::has("TZ"sv)) {
        if (auto time_zone_watcher = Core::TimeZoneWatcher::create(); time_zone_watcher.is_error()) {
            warnln("Unable to monitor system time zone: {}", time_zone_watcher.error());
        } else {
            m_time_zone_watcher = time_zone_watcher.release_value();

            m_time_zone_watcher->on_time_zone_changed = [this] { system_time_zone_did_change(); };
        }
    }

    m_image_decoder_manager = make<ImageDecoderManager>();
    TRY(launch_request_server());
    if (prepare_platform_features() == CompositorLaunch::Now) {
        auto generation = m_compositor_generation;
        if (auto result = launch_compositor_process(); result.is_error()) {
            // A launch leaves the generation unchanged if its process can't be started at all, which trying again won't fix.
            if (m_compositor_generation == generation)
                return result.release_error();
            retry_compositor_launch_later(result.error());
        }
    } else {
        // Pages opened in the meantime are attached to the Compositor once it is up, as after a crash.
        when_platform_features_are_current([this] {
            bring_up_compositor_process();
        });
    }

    // The first page to play media should not have to wait for this, and the first frames, which are painted once the GPU
    // is known, should not have to compete with it.
    m_video_decoder_capabilities_startup_timer = Core::Timer::create_single_shot(video_decoder_capabilities_startup_delay, [this] {
        update_video_decoder_capabilities();
    });
    when_compositor_gpu_device_is_known([this](auto const&) {
        m_video_decoder_capabilities_startup_timer->start();
    });

    if (m_browser_options.devtools_port.has_value()) {
        // Defer launching devtools until the entire application is initialized.
        Core::deferred_invoke([this]() {
            if (auto result = launch_devtools_server(); result.is_error())
                warnln("Unable to launch devtools server: {}", result.error());
        });
    }

    return {};
}

static constexpr u32 system_facts_cache_format = 3;

static ByteString platform_features_cache_path()
{
    auto const& profile = Application::profile();
    return LexicalPath::join(profile.paths().cache, "SystemFacts.json"sv).string();
}

static Optional<SystemFacts> read_cached_system_facts(ByteString const& path)
{
    auto file = Core::File::open(path, Core::File::OpenMode::Read);
    if (file.is_error())
        return {};
    auto contents = file.value()->read_until_eof();
    if (contents.is_error())
        return {};
    auto json = JsonValue::from_string(contents.value());
    if (json.is_error() || !json.value().is_object())
        return {};
    auto const& object = json.value().as_object();
    if (object.get_u32("format"sv) != system_facts_cache_format)
        return {};
    auto facts_object = object.get_object("facts"sv);
    if (!facts_object.has_value())
        return {};
    auto facts = SystemFacts::from_json(*facts_object);
    if (facts.is_error())
        return {};
    return facts.release_value();
}

static ErrorOr<void> write_cached_system_facts(ByteString const& path, SystemFacts const& facts)
{
    JsonObject object;
    object.set("format"sv, system_facts_cache_format);
    object.set("facts"sv, facts.to_json());

    // The file is replaced whole, so that a crash while writing it cannot leave half a cache behind.
    auto temporary_path = ByteString::formatted("{}.new", path);
    auto file = TRY(Core::File::open(temporary_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    auto serialized = object.serialized();
    TRY(file->write_until_depleted(serialized.bytes()));
    file->close();
    TRY(FileSystem::move_file(path, temporary_path));
    return {};
}

Application::CompositorLaunch Application::prepare_platform_features()
{
    // Test results must not depend on the machine's GPU, and test mode paints on the CPU regardless of what it has.
    if (m_web_content_options.is_test_mode == IsTestMode::Yes) {
        reevaluate_platform_features();
        return CompositorLaunch::Now;
    }

    auto cached_facts = read_cached_system_facts(platform_features_cache_path());
    m_system_probe = SystemProbeClient::launch(platform_presentation_gpu_device(), [this](SystemFacts const& facts) {
        system_facts_arrived(facts);
    });
    // A probe that could not be launched has already reported so.
    if (m_system_probe->has_finished())
        return CompositorLaunch::Now;

    m_platform_features_startup_timer = Core::Timer::create_single_shot(SystemProbeClient::startup_deadline, [this] {
        if (m_system_probe->read_available_output() == SystemProbeClient::ReadResult::Pending)
            run_platform_feature_callbacks();
    });
    m_platform_features_startup_timer->start();

    // The Compositor starts from cached facts. If it needs facts and has none, it waits for the probe to report
    // or for the startup deadline, whichever comes first.
    auto launch = CompositorLaunch::Now;
    if (cached_facts.has_value())
        m_system_facts = cached_facts.release_value();
    else if (!PlatformFeatureDecisions::decides_without_facts(FeatureProcess::Compositor, m_feature_overrides))
        launch = CompositorLaunch::WhenPlatformFeaturesAreCurrent;

    reevaluate_platform_features();
    return launch;
}

void Application::system_facts_arrived(SystemFacts const& facts)
{
    if (m_platform_features_startup_timer)
        m_platform_features_startup_timer->stop();

    if (facts.probe_failure.has_value()) {
        warnln("The system probe failed: {}", *facts.probe_failure);
        // The next launch waits for its probe rather than trusting facts that this one could not confirm.
        (void)FileSystem::remove(platform_features_cache_path(), FileSystem::RecursionMode::Disallowed);
    } else if (auto result = write_cached_system_facts(platform_features_cache_path(), facts); result.is_error()) {
        warnln("Could not cache the system's facts: {}", result.error());
    }

    m_system_facts = facts;
    reevaluate_platform_features();

    // RequestServer leaves curl's TLS configuration alone in this case, rather than corrupt memory, but the user can only
    // fix it by rebuilding Ladybird.
    if (facts.openssl.has_value() && facts.openssl->curl_uses_another_openssl()) {
        warnln("The system's curl uses OpenSSL {}, but Ladybird was built against OpenSSL {}. Rebuild Ladybird against the system's OpenSSL.",
            *facts.openssl->curl_version, facts.openssl->linked_version);
        display_openssl_mismatch(*facts.openssl);
    }

    // A Compositor started from the cached facts is relaunched with the features the system has now.
    if (m_compositor_client && m_platform_feature_decisions->features_for(FeatureProcess::Compositor).to_byte_string() != m_compositor_launched_features) {
        dbgln("The Compositor's platform features changed, relaunching it");
        m_compositor_relaunch_is_planned = true;
        m_compositor_client->shutdown();
    }

    run_platform_feature_callbacks();
}

void Application::run_platform_feature_callbacks()
{
    m_platform_features_startup_timer = nullptr;
    auto callbacks = move(m_callbacks_awaiting_current_platform_features);
    for (auto& callback : callbacks)
        callback();
}

void Application::reevaluate_platform_features()
{
    m_platform_feature_decisions = PlatformFeatureDecisions::evaluate(m_system_facts, m_feature_overrides, m_feature_runtime_failures);
    SupportUI::platform_features_changed();

    // The features decide which decoders a VideoDecoderServer hosts. They change when the facts arrive after the startup
    // deadline, by when others have been used, and when a feature fails at runtime.
    if (m_video_decoder_capabilities.has_value())
        update_video_decoder_capabilities();
}

JsonArray Application::platform_features_json(Optional<FeatureProcess> process) const
{
    JsonArray features;
    for (auto feature : PlatformFeatures::all_features) {
        if (process.has_value() && PlatformFeatures::process_of(feature) != *process)
            continue;
        auto const& status = m_platform_feature_decisions->status_of(feature);
        if (status.state == FeatureStatus::State::NotBuilt)
            continue;
        JsonObject object;
        object.set("id"sv, PlatformFeatures::feature_id(feature));
        object.set("process"sv, PlatformFeatures::process_name(PlatformFeatures::process_of(feature)));
        if (auto dependency = PlatformFeatures::dependency_of(feature); dependency.has_value())
            object.set("dependency"sv, PlatformFeatures::feature_id(*dependency));
        object.set("state"sv, feature_state_name(status.state));
        object.set("forced"sv, status.forced);
        object.set("reason"sv, status.reason);
        if (!status.rule_id.is_empty())
            object.set("rule"sv, status.rule_id);
        if (status.blocking_feature.has_value())
            object.set("blocked_by"sv, PlatformFeatures::feature_id(*status.blocking_feature));
        features.must_append(move(object));
    }
    return features;
}

JsonObject Application::platform_features_report() const
{
    JsonObject report;
    report.set("features"sv, platform_features_json({}));
    report.set("describes_gpu"sv, PlatformFeatures::this_build.paints_through_vulkan || PlatformFeatures::this_build.shares_direct3d_textures);
    report.set("describes_ffmpeg"sv, PlatformFeatures::this_build.decodes_video_through_vulkan());
    report.set("facts"sv, m_system_facts.to_json());
    if (m_system_facts.probe_failure.has_value())
        report.set("probe_failure"sv, *m_system_facts.probe_failure);
    return report;
}

ByteString Application::describe_platform_features_for_report(Optional<FeatureProcess> process) const
{
    StringBuilder builder;
    builder.appendff("Platform features: {}\n", platform_features_json(process).serialized());

    if (auto const& gpu = m_system_facts.gpu; gpu.has_value()) {
        builder.appendff("GPU device: {} ({:04x}:{:04x})\n", gpu->device_name, gpu->vendor_id, gpu->device_id);
        builder.appendff("GPU driver: {} {}\n", gpu->driver_name, gpu->driver_info);
    } else if (auto const& direct3d = m_system_facts.direct3d; direct3d.has_value()) {
        builder.appendff("GPU device: {} ({:04x}:{:04x})\n", direct3d->device_name, direct3d->vendor_id, direct3d->device_id);
        builder.appendff("GPU driver: {}\n", direct3d->driver_version);
    }

    // The identity is unique to the machine, and no rule reads it.
    auto facts = m_system_facts.to_json();
    if (auto gpu = facts.get_object("gpu"sv); gpu.has_value())
        gpu->remove("device_identity"sv);
    builder.appendff("Platform facts: {}\n", facts.serialized());
    if (m_system_facts.probe_failure.has_value())
        builder.appendff("Platform probe failure: {}\n", *m_system_facts.probe_failure);

    // Reports carry plain text, and drivers name themselves however they like.
    StringBuilder sanitized;
    for (auto character : builder.string_view())
        sanitized.append(character == '\n' || is_ascii_printable(character) ? character : '?');
    return sanitized.to_byte_string();
}

void Application::when_platform_features_are_current(Function<void()> callback)
{
    if (m_platform_features_startup_timer) {
        m_callbacks_awaiting_current_platform_features.append(move(callback));
        return;
    }
    callback();
}

PlatformFeatures::ProcessFeatures Application::platform_features_for(FeatureProcess process) const
{
    return m_platform_feature_decisions->features_for(process);
}

ErrorOr<void> Application::launch_compositor_process()
{
    VERIFY(!m_compositor_client);
    m_compositor_launch_time = MonotonicTime::now();
    auto features = m_platform_feature_decisions->features_for(FeatureProcess::Compositor);
    m_compositor_launched_features = features.to_byte_string();
    auto gpu_painting_enabled = features.is_enabled(PlatformFeatures::Feature::GpuPainting);
    if (exchange(m_compositor_gpu_painting_enabled, gpu_painting_enabled) != gpu_painting_enabled)
        on_compositor_gpu_painting_changed();
    m_compositor_client = TRY(WebView::launch_compositor_process(m_compositor_launched_features));
    // A launch that fails partway ends the Compositor it started, so that another can be launched in its place.
    ArmedScopeGuard end_compositor_on_failure = [this] {
        m_compositor_client->on_death = nullptr;
        m_compositor_client->shutdown();
        m_compositor_client = nullptr;
    };
    ++m_compositor_generation;
    m_compositor_client->on_death = [this, compositor_client = m_compositor_client->make_weak_ptr<CompositorClient>()] {
        // This runs on a later turn, by which time a launch that failed has given this Compositor up, and retries.
        if (!compositor_client || compositor_client.ptr() != m_compositor_client.ptr())
            return;
        handle_compositor_process_death();
    };
    m_compositor_client->on_gpu_device_reported = [this](Optional<Gfx::GpuDeviceIdentity> identity, Optional<Gfx::DrmRenderNode> render_node) {
        compositor_reported_gpu_device({ move(identity), render_node });
    };

    update_compositor_high_dynamic_range_surfaces();

    auto presentation_channel = TRY(IPC::open_channel<CompositorPresentationClient>());
    auto presentation_id = m_compositor_client->try_create_presentation_connection(move(presentation_channel.peer_end), !platform_reports_scroll_momentum(), platform_scrolls_elastically());
    if (presentation_id.is_error())
        return Error::from_string_literal("Compositor process disconnected while creating presentation connection");
    m_compositor_presentation_client = presentation_channel.connection;
    m_compositor_presentation_id = presentation_id.value();
    m_compositor_presentation_client->async_set_scrollbar_track_press_jumps(platform_scrollbar_track_press_jumps());
    platform_scrollbar_visibility_changed();
    send_motion_preference_to_compositor();
    m_compositor_presentation_client->on_death = [this, presentation_client = m_compositor_presentation_client->make_weak_ptr<CompositorPresentationClient>()] {
        // NB: This runs on a later turn, by which time a new Compositor can have replaced the one this belonged to.
        if (!presentation_client || presentation_client.ptr() != m_compositor_presentation_client.ptr())
            return;
        // NB: Our pages can neither show frames nor take input through the Compositor without this connection, so
        //     losing it is a Compositor failure. Closing the management connection ends the Compositor, and we
        //     restart it and rebind our pages as after a crash.
        if (m_compositor_client)
            m_compositor_client->shutdown();
    };

    end_compositor_on_failure.disarm();
    return {};
}

void Application::compositor_reported_gpu_device(CompositorGpuDevice device)
{
    auto previous_device = exchange(m_compositor_gpu_device, device);

    // Frames decoded on another GPU cannot be displayed by this Compositor, so decoding starts over on its own. Each
    // MediaServer relaunches its server when it next asks for one.
    if (previous_device.has_value() && *previous_device != device)
        shut_down_video_decoder_servers();

    auto callbacks = move(m_callbacks_awaiting_compositor_gpu_device);
    for (auto& callback : callbacks)
        callback(device);

    if (m_video_decoder_capabilities.has_value())
        update_video_decoder_capabilities();
}

void Application::when_compositor_gpu_device_is_known(CompositorGpuDeviceCallback callback)
{
    if (m_compositor_gpu_device.has_value()) {
        callback(*m_compositor_gpu_device);
        return;
    }
    m_callbacks_awaiting_compositor_gpu_device.append(move(callback));
}

Optional<ByteBuffer> Application::video_decoder_capabilities() const
{
    return m_video_decoder_capabilities.map([](auto const& known) { return known.capabilities; });
}

Application::VideoDecoderEnvironment Application::video_decoder_environment() const
{
    return { *m_compositor_gpu_device, platform_features_for(FeatureProcess::VideoDecoderServer).to_byte_string() };
}

void Application::request_video_decoder_capabilities(IPC::Reply<Optional<ByteBuffer>> reply)
{
    m_video_decoder_capabilities_requests.append(move(reply));
    update_video_decoder_capabilities();
}

void Application::update_video_decoder_capabilities()
{
    when_compositor_gpu_device_is_known([this](auto const&) {
        when_platform_features_are_current([this] {
            if (Core::EventLoop::current().was_exit_requested())
                return;

            auto environment = video_decoder_environment();
            if (m_video_decoder_capabilities.has_value()) {
                if (m_video_decoder_capabilities->environment == environment) {
                    answer_video_decoder_capabilities_requests();
                    return;
                }
                // What a server could decode on another GPU or with other features is not known to hold for these, so
                // the MediaServers forget it at once, and their questions wait for the new answer.
                set_video_decoder_capabilities({});
            }

            if (exchange(m_is_querying_video_decoder_capabilities, true))
                return;
            auto result = query_video_decoder_capabilities(environment.gpu_device.identity, environment.gpu_device.render_node, [this, environment](IPC::ReplyOr<ByteBuffer> reply) {
                m_is_querying_video_decoder_capabilities = false;
                // The GPU or the features may have changed in the meantime. An answer for the old ones is not kept, and
                // the requests wait for a server that answers for the current ones.
                if (environment != video_decoder_environment()) {
                    update_video_decoder_capabilities();
                    return;
                }
                // A server that was lost is replaced only for a request that waits, for as long as new ones are launched.
                auto server_was_lost = reply.is_error() && reply.error() == IPC::ReplyError::PeerDisconnected;
                if (server_was_lost && !m_video_decoder_capabilities_requests.is_empty()) {
                    update_video_decoder_capabilities();
                    return;
                }
                if (!reply.is_error())
                    set_video_decoder_capabilities(VideoDecoderCapabilities { environment, reply.release_value() });
                answer_video_decoder_capabilities_requests();
            });
            if (result.is_error()) {
                warnln("Unable to ask a VideoDecoderServer what it can decode: {}", result.error());
                m_is_querying_video_decoder_capabilities = false;
                answer_video_decoder_capabilities_requests();
            }
        });
    });
}

void Application::set_video_decoder_capabilities(Optional<VideoDecoderCapabilities> capabilities)
{
    m_video_decoder_capabilities = move(capabilities);
    m_process_manager->for_each_process([&](Process& process) {
        if (process.type() != ProcessType::MediaServer)
            return;
        if (auto media_server = process.client<MediaClient::MediaServerControllerClient>())
            media_server->async_set_video_decoder_capabilities(video_decoder_capabilities());
    });
}

void Application::answer_video_decoder_capabilities_requests()
{
    for (auto const& reply : exchange(m_video_decoder_capabilities_requests, {}))
        reply(video_decoder_capabilities());
}

void Application::platform_scrollbar_track_press_behavior_changed()
{
    if (m_compositor_presentation_client)
        m_compositor_presentation_client->async_set_scrollbar_track_press_jumps(platform_scrollbar_track_press_jumps());
}

void Application::platform_scrollbar_visibility_changed()
{
    if (m_compositor_presentation_client)
        m_compositor_presentation_client->async_set_scrollbars_always_shown(m_settings->appearance().always_show_scrollbars || platform_scrollbars_always_shown());
}

void Application::send_motion_preference_to_compositor()
{
    if (!m_compositor_presentation_client)
        return;
    auto reduces_motion = m_motion == Web::CSS::PreferredMotion::Reduce || (m_motion == Web::CSS::PreferredMotion::Auto && platform_prefers_reduced_motion());
    m_compositor_presentation_client->async_set_reduces_motion(reduces_motion);
}

void Application::discard_input_events_routed_through_lost_compositor(WebContentClient& client)
{
    client.for_each_page([](WebContentPage& page) {
        if (page.displays_tab())
            page.view().discard_input_events_routed_through_lost_compositor({});
        return IterationDecision::Continue;
    });
}

void Application::handle_compositor_process_death()
{
    m_compositor_client = nullptr;
    if (m_compositor_presentation_client)
        m_compositor_presentation_client->on_death = nullptr;
    m_compositor_presentation_client = nullptr;

    // Nothing will forward or hand back the input events the dead compositor still held.
    WebContentClient::for_each_client([this](WebContentClient& client) {
        discard_input_events_routed_through_lost_compositor(client);
        return IterationDecision::Continue;
    });

    if (Core::EventLoop::current().was_exit_requested())
        return;
    switch (m_compositor_recovery_state) {
    case CompositorRecoveryState::Idle:
        break;
    case CompositorRecoveryState::Queued:
        return;
    case CompositorRecoveryState::Recovering:
        warnln("Compositor process died while recovering, crashing Browser");
        VERIFY_NOT_REACHED();
    }

    m_compositor_recovery_state = CompositorRecoveryState::Queued;
    Core::deferred_invoke([this] {
        VERIFY(m_compositor_recovery_state == CompositorRecoveryState::Queued);
        m_compositor_recovery_state = CompositorRecoveryState::Idle;
        recover_compositor_process();
    });

    if (on_compositor_process_death)
        on_compositor_process_death();
}

void Application::recover_compositor_process()
{
    if (Core::EventLoop::current().was_exit_requested())
        return;

    bool counts_as_crash = !exchange(m_compositor_relaunch_is_planned, false);

    // A Compositor that ran for a while before it crashed starts the count over, so that only crashes in quick
    // succession add up to the restart limit.
    if (counts_as_crash && MonotonicTime::now() - m_compositor_launch_time >= m_compositor_stable_uptime)
        m_compositor_restart_count = 0;

    if (counts_as_crash)
        relaunch_compositor_process_after_failure();
    else
        relaunch_compositor_process(false);
}

void Application::relaunch_compositor_process_after_failure()
{
    // A Compositor started from cached facts may have died because the system changed. Wait for the probe or the
    // startup deadline, and only count a crash if the features are the same.
    when_platform_features_are_current([this] {
        auto features = m_platform_feature_decisions->features_for(FeatureProcess::Compositor).to_byte_string();
        relaunch_compositor_process(features == m_compositor_launched_features);
    });
}

void Application::relaunch_compositor_process(bool counts_as_crash)
{
    if (Core::EventLoop::current().was_exit_requested())
        return;

    if (counts_as_crash) {
        constexpr size_t max_compositor_restart_count = 3;
        if (m_compositor_restart_count >= max_compositor_restart_count) {
            if (!m_platform_feature_decisions->is_enabled(PlatformFeatures::Feature::GpuPainting)) {
                warnln("Compositor process crashed repeatedly, crashing Browser");
                VERIFY_NOT_REACHED();
            }
            warnln("Compositor process crashed repeatedly while painting on the GPU, painting on the CPU instead");
            m_feature_runtime_failures.set(PlatformFeatures::Feature::GpuPainting, "The Compositor crashed repeatedly while painting on the GPU"_string);
            reevaluate_platform_features();
            m_compositor_restart_count = 0;
        }

        ++m_compositor_restart_count;
        dbgln("Compositor process died, restarting ({}/{})", m_compositor_restart_count, max_compositor_restart_count);
    }

    VERIFY(m_compositor_recovery_state == CompositorRecoveryState::Idle);
    m_compositor_recovery_state = CompositorRecoveryState::Recovering;
    ScopeGuard clear_recovery_flag = [this] {
        m_compositor_recovery_state = CompositorRecoveryState::Idle;
    };
    bring_up_compositor_process();
}

void Application::retry_compositor_launch_later(Error const& error)
{
    warnln("Unable to launch Compositor process: {}", error);
    // The launch is tried again as a crash, so a Compositor that never launches ends as one that keeps crashing does.
    m_compositor_relaunch_timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(1), [this] {
        m_compositor_relaunch_timer = nullptr;
        if (!m_compositor_client)
            relaunch_compositor_process_after_failure();
    });
    m_compositor_relaunch_timer->start();
}

void Application::bring_up_compositor_process()
{
    if (Core::EventLoop::current().was_exit_requested())
        return;

    if (auto result = launch_compositor_process(); result.is_error()) {
        retry_compositor_launch_later(result.error());
        return;
    }

    Vector<NonnullRefPtr<WebContentClient>> clients;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        client.compositor_connection_losses({}).forget();
        if (client.is_open())
            clients.append(NonnullRefPtr { client });
        return IterationDecision::Continue;
    });
    if (!reconnect_to_compositor(move(clients)))
        return;

    auto workers = move(m_workers_awaiting_compositor);
    for (auto& [weak_worker, client, reply] : workers) {
        if (auto worker = weak_worker.strong_ref(); worker && worker->is_open())
            connect_worker_to_compositor(*worker, move(client), move(reply));
    }
    WorkerAgentManager::the().notify_compositor_process_reconnected(m_compositor_generation);
}

void Application::reconnect_after_compositor_connection_loss(WebContentClient& client)
{
    // NB: A Compositor that is gone itself is replaced, which reconnects every process.
    if (m_compositor_recovery_state != CompositorRecoveryState::Idle || !can_send_compositor_process_ipc(m_compositor_client))
        return;

    if (!client.compositor_connection_losses({}).may_reconnect_after_another()) {
        warnln("WebContent process {} keeps losing its connection to the Compositor", client.pid());
        end_process_that_cannot_show_anything(client);
        return;
    }

    dbgln("WebContent process {} lost its connection to the Compositor, connecting it again", client.pid());
    // NB: The Compositor may have yet to hear of the loss, and lets go of the contexts that are made anew here first.
    m_compositor_client->async_disconnect_web_content(*client.compositor_connection_id({}));
    Vector<NonnullRefPtr<WebContentClient>> clients;
    clients.append(NonnullRefPtr { client });
    (void)reconnect_to_compositor(clients);
    // NB: The Compositor has created the new contexts by now, so the input that was held back can't reach the old ones.
    discard_input_events_routed_through_lost_compositor(client);
}

void Application::end_process_that_cannot_show_anything(WebContentClient& client)
{
    (void)process_manager().terminate_child(client.child_id(), Core::Process::TerminationMode::Forceful);
    client.shutdown();
}

// Answers whether the Compositor was there to the end.
bool Application::reconnect_to_compositor(Vector<NonnullRefPtr<WebContentClient>> clients)
{
    Vector<NonnullRefPtr<WebContentClient>> unreachable_clients;
    for (auto& client : clients) {
        if (auto result = client->reconnect_to_compositor_process({}); result.is_error()) {
            warnln("Unable to reconnect WebContent process {} to Compositor: {}", client->pid(), result.error());
            unreachable_clients.append(client);
        }
    }
    // A process that went away while no Compositor ran won't name the frames of its screenshots.
    fail_screenshots_of_closed_web_content_clients();
    for (auto& client : clients) {
        if (unreachable_clients.contains_slow(client))
            continue;
        if (auto result = client->recreate_compositor_contexts({}); result.is_error()) {
            warnln("Unable to recreate Compositor contexts for WebContent process {}: {}", client->pid(), result.error());
            unreachable_clients.append(client);
        }
    }
    m_compositor_context_nesting.nest_contexts_made_anew();
    // A Compositor that died while the pages reconnected has its own recovery queued, which reconnects them again.
    if (!can_send_compositor_process_ipc(m_compositor_client))
        return false;

    // A page process that can't reach the Compositor can't show anything, so it's ended, and its tabs show the crashed
    // page, from which a reload starts a process that connects afresh.
    for (auto& client : unreachable_clients) {
        clients.remove_first_matching([&](auto& other) { return other.ptr() == client.ptr(); });
        end_process_that_cannot_show_anything(client);
    }
    for (auto& client : clients)
        client->replay_compositor_view_state_after_reconnect({});
    for (auto& client : clients)
        client->notify_compositor_process_reconnected({});
    return true;
}

static Function<void()> post_report_through_request_server(URL::URL url, Vector<HTTP::Header> headers, ByteString body, Function<void(ReportSubmission::PostResponse)> on_response)
{
    UIRequestSession session { IsPrivate::No };
    auto request = session.start_request("POST"sv, url, *HTTP::HeaderList::create(move(headers)), body.bytes(), HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No);
    if (!request) {
        on_response({ .had_network_error = true, .response_code = {}, .headers = {}, .body = {} });
        return {};
    }

    request->set_buffered_request_finished_callback(
        [request = request.ptr(), on_response = move(on_response)](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const& network_error,
            HTTP::HeaderList const& response_headers, Optional<u32> response_code, Optional<String> const&,
            Requests::CacheState, Core::ImmutableBytes payload) {
            // A request cannot be destroyed from inside its own callback.
            Core::deferred_invoke([protector = NonnullRefPtr { *request }] { });

            on_response({ .had_network_error = network_error.has_value(), .response_code = response_code, .headers = response_headers.headers(), .body = ByteString::copy(payload.bytes()) });
        });
    return [request = request.release_nonnull()] { request->stop(); };
}

ErrorOr<void> Application::launch_request_server()
{
    m_request_server_manager = make<RequestServerManager>();
    (void)TRY(m_request_server_manager->browser_instance(*m_default_session));
    ReportSubmission::set_post_function(post_report_through_request_server);

    if (m_browser_options.dns_settings.has_value())
        m_settings->set_dns_settings_of_command_line(m_browser_options.dns_settings.value());

    return {};
}

static Optional<RequestServerSiteBindings::HostPermissionClient> host_permission_client(int client_id)
{
    Optional<RequestServerSiteBindings::HostPermissionClient> host_permission_client;
    auto check_bindings = [&](RequestServerSiteBindings const& bindings) {
        if (!bindings.has_client(client_id))
            return IterationDecision::Continue;
        host_permission_client = bindings.host_permission_client(client_id).copy();
        return IterationDecision::Break;
    };
    WebContentClient::for_each_client([&](WebContentClient& client) { return check_bindings(client.request_server_site_bindings()); });
    WorkerAgentManager::the().for_each_request_server_site_bindings([&](RequestServerSiteBindings& bindings) { return check_bindings(bindings); });
    return host_permission_client;
}

static bool is_url_of_site(URL::URL const& url, Utf16String const& site)
{
    return URL::Site::serialize_for_partitioning(url.origin()) == site;
}

// A request of script of an extension's page or worker to a host that the extension has a host permission for uses the
// cookies of that host as its own pages do, first-party. LibFetch sends such a request (fetch() or XMLHttpRequest) whose
// every URL so far its origin may read as its own through the RequestServer of the host's site, on a client that the Hub
// connected for that. That RequestServer gets the cookies only for a URL of its own site, and only while the extension
// has a host permission for that URL.
// INTEROP: Other browsers treat every load that an extension starts to such a host as not foreign, also those of
//          subresources and those after a redirect through other hosts. Those keep the usual cross-site treatment here.
// Returns false if the client may use no cookies at all for the URL.
[[nodiscard]] static bool use_cookies_as_extension_with_host_permission(int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext>& partition_context, HTTP::Cookie::SameSiteContext& same_site_context)
{
    auto client = host_permission_client(client_id);
    if (client.has_value()) {
        if (!is_url_of_site(url, client->site))
            return false;

        auto extension = ExtensionWebRequests::extension_of_client(client_id);
        if (extension && extension->is_loaded() && extension->has_host_permission(url)) {
            partition_context = HTTP::Cookie::PartitionContext { .top_level_site = client->site, .has_cross_site_ancestor = false };
            return true;
        }

        // NB: Without the permission, this is a request in the extension's own context, like that of a subresource.
        partition_context = HTTP::Cookie::PartitionContext { .top_level_site = client->extension_site, .has_cross_site_ancestor = false };
        same_site_context.status = HTTP::Cookie::SameSiteStatus::CrossSite;
        return true;
    }

    // NB: An HTTP(S) URL is never same-site with the context of an extension's page or worker.
    if (url.scheme().is_one_of("http"sv, "https"sv) && ExtensionWebRequests::extension_of_client(client_id))
        same_site_context.status = HTTP::Cookie::SameSiteStatus::CrossSite;
    return true;
}

// Authentication entries are for a top-level site, like the cookies of a partition. Those that an extension's requests
// use are the extension's own, also for a host that it has a host permission for.
static Optional<Utf16String> authentication_partition(int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context)
{
    if (auto client = host_permission_client(client_id); client.has_value())
        return is_url_of_site(url, client->site) ? client->extension_site : Optional<Utf16String> {};
    return partition_context.map([](auto const& context) { return context.top_level_site; });
}

// Whether the URL is of a serialized site, leaving aside the scheme: The page of a site may still be an insecure one.
static bool is_of_site(URL::URL const& url, Utf16String const& site)
{
    auto site_url = URL::Parser::basic_parse(site.to_utf8());
    return site_url.has_value() && url.origin().is_schemelessly_same_site(site_url->origin());
}

void Application::configure_request_server_control_client(Requests::RequestControlClient& control_client, RequestServerInstance& instance)
{
    // NB: Each RequestServer counts the IDs of its webRequest decisions from its own start.
    static u64 s_next_request_server_id = 0;
    auto request_server_id = ++s_next_request_server_id;

    ExtensionWebRequests::request_server_did_start(request_server_id, control_client);
    control_client.on_request_server_died = [request_server_id, on_died = move(control_client.on_request_server_died)] {
        ExtensionWebRequests::request_server_went_away(request_server_id);
        if (on_died)
            on_died();
    };

    // A RequestServer only speaks for its own clients, whichever client a message names.
    auto session_of_client = [weak_instance = instance.make_weak_ptr()](int client_id) -> RefPtr<BrowsingSession> {
        auto instance = weak_instance.strong_ref();
        if (!instance || !instance->has_client_or_ui_client(client_id))
            return {};
        return the().session_for_request_server_client(client_id);
    };

    control_client.on_store_response_cookies_and_hsts_policy = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, Vector<HTTP::Cookie::ParsedCookie> const& cookies, Optional<HTTP::HSTS::ParsedHSTSPolicy> const& hsts_policy) {
        auto session = session_of_client(client_id);
        if (!session)
            return;

        // NB: The client must be bound to the context that it names before the Hub may give it another one.
        auto is_bound_to_context = the().request_server_client_may_use_cookies_in(client_id, partition_context);
        auto is_first_party = is_bound_to_context && !host_permission_client(client_id).has_value() && is_of_site(url, partition_context->top_level_site);
        if (is_bound_to_context && use_cookies_as_extension_with_host_permission(client_id, url, partition_context, same_site_context)) {
            for (auto const& cookie : cookies)
                session->cookie_jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, partition_context, same_site_context);
        }

        // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
        // AD-HOC: The RFC has the UA note the host of any response with a valid header field as a Known HSTS Host. We
        //         do so only for the site that the user is visiting, so that no site decides how another one is loaded.
        if (is_first_party && hsts_policy.has_value() && url.host().has_value() && url.host()->is_domain())
            session->hsts_store->store_policy(url.host()->get<String>(), *hsts_policy);
    };

    control_client.on_retrieve_http_cookie = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context) -> String {
        auto session = session_of_client(client_id);
        if (!session)
            return {};
        // NB: The client must be bound to the context that it names before the Hub may give it another one.
        if (!the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return {};
        if (!use_cookies_as_extension_with_host_permission(client_id, url, partition_context, same_site_context))
            return {};
        auto& cookie_jar = *session->cookie_jar;
        if constexpr (!REQUESTSERVER_WIRE_DEBUG)
            return cookie_jar.get_cookie(url, HTTP::Cookie::Source::Http, partition_context, same_site_context);
        auto started_at = MonotonicTime::now();
        auto cookie = cookie_jar.get_cookie(url, HTTP::Cookie::Source::Http, partition_context, same_site_context);
        auto elapsed_ms = (MonotonicTime::now() - started_at).to_milliseconds();
        if (elapsed_ms > 5) {
            dbgln("UI wire-cookie: get_cookie({}) took {} ms ({} bytes returned)",
                url, elapsed_ms, cookie.bytes().size());
        }
        return cookie;
    };

    control_client.on_retrieve_authorization = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context, Optional<u64> entry_id) -> Optional<Requests::RequestControlClient::Authorization> {
        auto session = session_of_client(client_id);
        auto top_level_site = authentication_partition(client_id, url, partition_context);
        if (!session || !top_level_site.has_value() || !the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return {};
        auto authorization = entry_id.has_value()
            ? session->authentication_store.authorization_for_entry(*top_level_site, url, *entry_id)
            : session->authentication_store.authorization_for_url(*top_level_site, url);
        return authorization.map([](auto& authorization) { return Requests::RequestControlClient::Authorization { move(authorization.value), authorization.entry }; });
    };

    control_client.on_reject_authentication_entry = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context, ByteString const& realm, u64 entry_id) {
        auto session = session_of_client(client_id);
        auto top_level_site = authentication_partition(client_id, url, partition_context);
        if (!session || !top_level_site.has_value() || !the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return;
        session->authentication_store.remove_rejected_entry(*top_level_site, url, realm, entry_id);
    };

    control_client.on_look_up_authentication_entry = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context, ByteString const& realm) -> Optional<u64> {
        auto session = session_of_client(client_id);
        auto top_level_site = authentication_partition(client_id, url, partition_context);
        if (!session || !top_level_site.has_value() || !the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return {};
        return session->authentication_store.entry_for_realm(*top_level_site, url, realm);
    };

    control_client.on_prompt_for_credentials = [session_of_client](int client_id, u64 page_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context, ByteString const& realm, IPC::Reply<Optional<u64>> reply) {
        auto session = session_of_client(client_id);
        auto top_level_site = authentication_partition(client_id, url, partition_context);
        if (!session || !top_level_site.has_value() || !the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return reply({});

        ViewImplementation* view = nullptr;
        WebContentClient::for_each_client([&](WebContentClient& client) {
            if (!client.request_server_site_bindings().has_client(client_id))
                return IterationDecision::Continue;
            if (auto* page = client.page(Web::PageId { page_id }))
                view = page->view_if_exists();
            return IterationDecision::Break;
        });
        if (!view)
            return reply({});
        prompt_for_credentials(*view, session.release_nonnull(), top_level_site.release_value(), url, realm, move(reply));
    };

    control_client.on_store_url_credentials = [session_of_client](int client_id, URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context, ByteString const& realm) {
        auto session = session_of_client(client_id);
        auto top_level_site = authentication_partition(client_id, url, partition_context);
        if (!session || !top_level_site.has_value() || !url.includes_credentials() || !the().request_server_client_may_use_cookies_in(client_id, partition_context))
            return;
        session->authentication_store.set_credentials(*top_level_site, url, realm, AuthenticationStore::credentials_of(url));
    };

    control_client.on_web_request_will_start = [request_server_id, session_of_client](int client_id, Optional<u64> page_id, u64 web_request_id, u64 web_request_chain_id, URL::URL const& url, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<Vector<ByteString>> request_body_form_data, Optional<ByteBuffer> request_body_bytes, u64 request_body_size, Optional<ByteString> request_body_error, Requests::RequestControlClient::DecideWebRequest decide) {
        auto session = session_of_client(client_id);
        auto tab_id = ExtensionTabs::tab_of_request(client_id, page_id);
        auto frame = ExtensionWebRequests::frame_of_request(client_id, page_id, document_namespace_id, document_local_id);
        Optional<ExtensionWebRequestBody> request_body;
        if (request_body_form_data.has_value() || request_body_bytes.has_value() || request_body_error.has_value())
            request_body = ExtensionWebRequestBody { .form_data = move(request_body_form_data), .bytes = move(request_body_bytes), .size = request_body_size, .error = move(request_body_error) };
        ExtensionWebRequests::will_start_request(session, client_id, { request_server_id, web_request_id }, web_request_chain_id, { .id = 0, .url = url, .method = method, .resource_type = resource_type, .document_url = ExtensionWebRequests::document_url_of_request(client_id, page_id, document_namespace_id, document_local_id, document_url), .document_origin = move(frame.document_origin), .document_id = frame.document_id, .parent_document_url = move(frame.parent_document_url), .request_headers = {}, .status_code = {}, .response_headers = {}, .from_cache = false, .tab_id = tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .background_page_extension_uuid = ExtensionWebRequests::extension_uuid_of_background_page_request(client_id, page_id), .child_id_of_requester = ExtensionWebRequests::child_id_of_client(client_id), .request_body = move(request_body) }, move(decide));
    };
    control_client.on_web_request_will_send_headers = [request_server_id, session_of_client](int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL const& url, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Vector<HTTP::Header> const& request_headers, Requests::RequestControlClient::DecideWebRequest decide) {
        auto session = session_of_client(client_id);
        auto tab_id = ExtensionTabs::tab_of_request(client_id, page_id);
        auto frame = ExtensionWebRequests::frame_of_request(client_id, page_id, document_namespace_id, document_local_id);
        ExtensionWebRequests::will_send_headers(session, { request_server_id, web_request_id }, { .id = extension_request_id, .url = url, .method = method, .resource_type = resource_type, .document_url = ExtensionWebRequests::document_url_of_request(client_id, page_id, document_namespace_id, document_local_id, document_url), .document_origin = move(frame.document_origin), .document_id = frame.document_id, .parent_document_url = move(frame.parent_document_url), .request_headers = request_headers, .status_code = {}, .response_headers = {}, .from_cache = false, .tab_id = tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .background_page_extension_uuid = ExtensionWebRequests::extension_uuid_of_background_page_request(client_id, page_id), .child_id_of_requester = ExtensionWebRequests::child_id_of_client(client_id) }, move(decide));
    };
    control_client.on_web_request_choose_proxy = [request_server_id, session_of_client](int client_id, Optional<u64> page_id, u64 web_request_id, u64 web_request_chain_id, u64 extension_request_id, URL::URL const& url, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Vector<HTTP::Header> const& request_headers, Requests::RequestControlClient::DecideWebRequest decide) {
        auto session = session_of_client(client_id);
        auto tab_id = ExtensionTabs::tab_of_request(client_id, page_id);
        auto frame = ExtensionWebRequests::frame_of_request(client_id, page_id, document_namespace_id, document_local_id);
        ExtensionWebRequests::choose_proxy(session, client_id, { request_server_id, web_request_id }, web_request_chain_id, { .id = extension_request_id, .url = url, .method = method, .resource_type = resource_type, .document_url = ExtensionWebRequests::document_url_of_request(client_id, page_id, document_namespace_id, document_local_id, document_url), .document_origin = move(frame.document_origin), .document_id = frame.document_id, .parent_document_url = move(frame.parent_document_url), .request_headers = request_headers, .status_code = {}, .response_headers = {}, .from_cache = false, .tab_id = tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .background_page_extension_uuid = ExtensionWebRequests::extension_uuid_of_background_page_request(client_id, page_id), .child_id_of_requester = ExtensionWebRequests::child_id_of_client(client_id) }, move(decide));
    };
    control_client.on_web_request_headers_received = [request_server_id, session_of_client](int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL const& url, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString const& status_line, ByteString const& ip, Vector<HTTP::Header> const& response_headers, bool from_cache, bool takes_supplied_credentials, Requests::RequestControlClient::DecideWebRequest decide) {
        auto session = session_of_client(client_id);
        auto tab_id = ExtensionTabs::tab_of_request(client_id, page_id);
        auto frame = ExtensionWebRequests::frame_of_request(client_id, page_id, document_namespace_id, document_local_id);
        ExtensionWebRequests::headers_received(session, { request_server_id, web_request_id }, { .id = extension_request_id, .url = url, .method = method, .resource_type = resource_type, .document_url = ExtensionWebRequests::document_url_of_request(client_id, page_id, document_namespace_id, document_local_id, document_url), .document_origin = move(frame.document_origin), .document_id = frame.document_id, .parent_document_url = move(frame.parent_document_url), .request_headers = {}, .status_code = status_code, .status_line = status_line, .ip = ip, .response_headers = response_headers, .from_cache = from_cache, .tab_id = tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .background_page_extension_uuid = ExtensionWebRequests::extension_uuid_of_background_page_request(client_id, page_id), .child_id_of_requester = ExtensionWebRequests::child_id_of_client(client_id) }, takes_supplied_credentials, move(decide));
    };
    control_client.on_web_request_finished = [request_server_id, session_of_client](int client_id, Optional<u64> page_id, u64 extension_request_id, URL::URL const& url, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString const& status_line, ByteString const& ip, Vector<HTTP::Header> const& response_headers, Optional<Requests::NetworkError> network_error, bool was_stopped, u64 awaited_web_request_id, bool from_cache) {
        auto session = session_of_client(client_id);
        auto tab_id = ExtensionTabs::tab_of_request(client_id, page_id);
        auto frame = ExtensionWebRequests::frame_of_request(client_id, page_id, document_namespace_id, document_local_id);
        Optional<u32> response_status_code;
        if (status_code != 0)
            response_status_code = status_code;
        ExtensionWebRequests::request_did_finish(session, { .id = extension_request_id, .url = url, .method = method, .resource_type = resource_type, .document_url = ExtensionWebRequests::document_url_of_request(client_id, page_id, document_namespace_id, document_local_id, document_url), .document_origin = move(frame.document_origin), .document_id = frame.document_id, .parent_document_url = move(frame.parent_document_url), .request_headers = {}, .status_code = response_status_code, .status_line = status_line, .ip = ip, .response_headers = response_headers, .from_cache = from_cache, .tab_id = tab_id, .redirect_url = {}, .error = {}, .frame_id = frame.frame_id, .parent_frame_id = frame.parent_frame_id, .background_page_extension_uuid = ExtensionWebRequests::extension_uuid_of_background_page_request(client_id, page_id) }, network_error, was_stopped ? ExtensionWebRequests::WasStopped::Yes : ExtensionWebRequests::WasStopped::No, { request_server_id, awaited_web_request_id });
    };

    TabPerformanceMonitor::configure(control_client, instance);
}

DevTools::DevToolsServer& Application::devtools_server()
{
    if (!m_devtools)
        m_devtools = DevTools::DevToolsServer::create(*this);
    return *m_devtools;
}

bool Application::is_inspected_by_another_program(u64 view_id) const
{
    if (!m_devtools)
        return false;
    auto session = m_devtools->session_inspecting(view_id);
    return session.has_value() && session == m_devtools->connected_session();
}

ErrorOr<void> Application::launch_devtools_server()
{
    VERIFY(!m_bound_devtools_port.has_value());

    auto port = m_browser_options.devtools_port.value_or(WebView::default_devtools_port);
    TRY(devtools_server().listen(port));
    if (port == 0) {
        auto bound_port = devtools_server().local_port();
        if (!bound_port.has_value()) {
            devtools_server().stop_listening();
            return Error::from_string_literal("Could not determine the DevTools server port");
        }
        port = *bound_port;
        warnln("DevTools server listening on port {}", port);
    }

    m_bound_devtools_port = port;
    on_devtools_enabled();

    return {};
}

ErrorOr<void> Application::launch_devtools_client()
{
    if (!m_bound_devtools_port.has_value())
        return Error::from_string_literal("DevTools is not currently enabled");

    if (devtools_server().connected_session().has_value())
        return Error::from_string_literal("A DevTools client is already connected");

    auto view = active_web_view();
    if (!view.has_value())
        return Error::from_string_literal("No active tab is available for DevTools");

    if (!m_devtools_client)
        m_devtools_client = DevTools::FirefoxClient::create();

    return m_devtools_client->ensure_running(*m_bound_devtools_port, view->view_id());
}

static NonnullRefPtr<Core::Timer> load_page_for_screenshot_and_exit(Core::EventLoop& event_loop, HeadlessWebView& view, URL::URL const& url, u32 screenshot_timeout)
{
    outln("Taking screenshot after {} seconds", screenshot_timeout);

    auto timer = Core::Timer::create_single_shot(
        AK::Duration::from_seconds(screenshot_timeout),
        [&]() {
            view.take_screenshot(ViewImplementation::ScreenshotType::Full)
                ->when_resolved([&event_loop](auto const& path) {
                    outln("Saved screenshot to: {}", path);
                    event_loop.quit(0);
                })
                .when_rejected([&event_loop](auto const& error) {
                    warnln("Unable to take screenshot: {}", error);
                    event_loop.quit(0);
                });
        });

    view.load_from_browser_ui(url);
    timer->start();

    return timer;
}

static void load_page_for_info_and_exit(Core::EventLoop& event_loop, HeadlessWebView& view, URL::URL const& url, WebView::PageInfoType type)
{
    view.on_load_finish = [&view, &event_loop, type](auto const&) {
        if (view.traversable().active_document().is_initial_about_blank())
            return;

        view.request_internal_page_info(type)
            ->when_resolved([&event_loop](auto const& text) {
                outln("{}", text);
                event_loop.quit(0);
            })
            .when_rejected([&event_loop](auto const& error) {
                warnln("Unable to get page info: {}", error);
                event_loop.quit(1);
            });
    };
    // NB: The load of a page that isn't loaded again never finishes.
    view.on_web_content_crashed = [&view, &event_loop](auto crash_reason) {
        if (view.loads_page_after_crash())
            return;
        if (crash_reason == ViewImplementation::WebContentCrashReason::ExceededMemoryLimit)
            warnln("Unable to get page info: the page was ended for its memory use");
        else
            warnln("Unable to get page info: the page keeps crashing");
        event_loop.quit(1);
    };

    view.load_from_browser_ui(url);
}

static void load_page_and_exit_on_close(Core::EventLoop& event_loop, HeadlessWebView& view, URL::URL const& url)
{
    view.on_close = [&event_loop]() {
        event_loop.quit(0);
    };

    view.load_from_browser_ui(url);
}

ErrorOr<int> Application::execute()
{
    if (!m_browser_options.headless_mode.has_value())
        set_media_session_platform_backend(create_media_session_platform_backend());

    OwnPtr<HeadlessWebView> view;
    RefPtr<Core::Timer> screenshot_timer;

    if (m_browser_options.headless_mode.has_value()) {
        auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        auto theme = TRY(Gfx::load_system_theme(theme_path.string()));

#if !defined(AK_OS_WINDOWS)
        if (*m_browser_options.headless_mode == HeadlessMode::Terminal)
            view = TRY(TerminalWebView::create(move(theme), m_browser_options.device_pixel_ratio, m_browser_options.show_terminal_status_line));
        else
#endif
            view = TRY(HeadlessWebView::try_create(move(theme), { m_browser_options.window_width, m_browser_options.window_height }));

        if (!m_browser_options.webdriver_browser_endpoint.has_value()) {
            if (m_browser_options.urls.size() != 1)
                return Error::from_string_literal("Headless mode currently only supports exactly one URL");

            view->report_only_own_crashes();

            switch (*m_browser_options.headless_mode) {
            case HeadlessMode::Screenshot:
                screenshot_timer = load_page_for_screenshot_and_exit(*m_event_loop, *view, m_browser_options.urls.first(), m_browser_options.screenshot_delay);
                break;
            case HeadlessMode::LayoutTree:
                load_page_for_info_and_exit(*m_event_loop, *view, m_browser_options.urls.first(), WebView::PageInfoType::LayoutTree);
                break;
            case HeadlessMode::Text:
                load_page_for_info_and_exit(*m_event_loop, *view, m_browser_options.urls.first(), WebView::PageInfoType::Text);
                break;
            case HeadlessMode::Manual:
                view->on_web_content_crashed = [view = view.ptr()](auto crash_reason) {
                    if (view->loads_page_after_crash())
                        return;
                    if (crash_reason == ViewImplementation::WebContentCrashReason::ExceededMemoryLimit)
                        warnln("The page was ended for its memory use, and isn't loaded again");
                    else
                        warnln("The page keeps crashing, and isn't loaded again");
                };
                [[fallthrough]];
            case HeadlessMode::Terminal:
                load_page_and_exit_on_close(*m_event_loop, *view, m_browser_options.urls.first());
                break;
            case HeadlessMode::Test:
                VERIFY_NOT_REACHED();
            }
        }
    }

    return m_event_loop->exec();
}

Core::EventLoop& Application::create_platform_event_loop()
{
    return Core::EventLoop::initialize_for_current_thread();
}

NonnullOwnPtr<CaptureAuthorizer> Application::create_capture_authorizer()
{
    return make<NoOpCaptureAuthorizer>();
}

NonnullOwnPtr<DefaultBrowser> Application::create_default_browser()
{
    return make<NoOpDefaultBrowser>();
}

ChildIdentity Application::add_child_process(WebView::Process&& process)
{
#if defined(AK_OS_LINUX)
    if (process.type() == ProcessType::Compositor)
        FFI::frame_threads_raise_main_thread(process.pid());
#endif
    return m_process_manager->add_process(move(process));
}

#if defined(AK_OS_MACH)
void Application::set_process_task_name_port(pid_t pid, Core::MachPort&& port)
{
    m_process_manager->set_process_task_name_port(pid, move(port));
}
#endif

#if defined(AK_OS_MACOS)
void Application::set_browser_process_transport_handler(Function<void(NonnullOwnPtr<IPC::Transport>)> handler)
{
    m_on_browser_process_transport = move(handler);
}
#endif

Optional<Process&> Application::find_process(pid_t pid)
{
    return m_process_manager->find_process(pid);
}

static bool exited_on_its_own_without_error(int exit_status)
{
#if defined(AK_OS_WINDOWS)
    return exit_status == 0;
#else
    return WIFEXITED(exit_status) && WEXITSTATUS(exit_status) == 0;
#endif
}

void Application::process_did_exit(Process&& process, Optional<int> exit_status)
{
#if defined(AK_OS_MACOS)
    // A helper that exits before it fetches its transport leaves its ports registered. Holding them would keep the
    // other end of the transport from noticing that the helper is gone.
    m_transport_bootstrap_server.unregister_child_transport(process.pid());
#endif

    if (m_event_loop->was_exit_requested())
        return;

    m_image_decoder_manager->process_did_exit(process.child_id());

    dbgln_if(WEBVIEW_PROCESS_DEBUG, "Process {} died, type: {}", process.pid(), process_name_from_type(process.type()));

    auto const& report_name = process.saved_crash_report_name();

    switch (process.type()) {
    case ProcessType::Compositor:
        if (auto client = process.client<CompositorClient>()) {
            if (auto on_death = move(client->on_death))
                on_death();
        }
        break;
    case ProcessType::ImageDecoder:
        // The processes it served ask for a new one when they next have an image to decode.
        break;
    case ProcessType::MediaServer:
        // The connection's holder launches a new MediaServer when it next connects a client.
        break;
    case ProcessType::AudioServer:
        // The connection's holder launches a new AudioServer when it next connects a client; the streams of the old
        // one report their loss and reopen.
        break;
    case ProcessType::CameraServer:
        // Likewise for the CameraServer and the streams of its cameras.
        break;
    case ProcessType::ScreenCaptureServer:
        // The screen capture sessions of its renderer end with it.
        break;
    case ProcessType::VideoDecoderServer:
        // The MediaServer it served asks for a new one once its decoders notice the loss.
        video_decoder_server_exited(process.child_id(), exit_status.has_value() && !exited_on_its_own_without_error(*exit_status));
        break;
    case ProcessType::WebRTCClient:
        // The WebContent process it served asks for a new one the next time it needs one.
        break;
    case ProcessType::RequestServer:
        if (auto client = process.client<Requests::RequestControlClient>()) {
            dbgln_if(WEBVIEW_PROCESS_DEBUG, "Restart request server");
            if (auto on_request_server_died = move(client->on_request_server_died))
                on_request_server_died();
        }
        break;
    case ProcessType::WebContent:
        if (auto client = process.client<WebContentClient>()) {
            if (m_spare_web_content_process == client)
                m_spare_web_content_process = nullptr;
            client->process_did_exit({});
            if (!report_name.is_empty())
                client->did_save_crash_report(report_name);
            m_web_content_clients.remove(client.release_nonnull());
        }
        break;
    case ProcessType::Browser:
    case ProcessType::UI:
    case ProcessType::Hub:
        dbgln("Invalid process type to be dying: {}", process_name_from_type(process.type()));
        VERIFY_NOT_REACHED();
    }

    if (report_name.is_empty())
        return;

    // A report waits until it is answered, on a tab's crash screen or in the list of reports.
    CrashReportOutbox::the().reports_changed();
}

ErrorOr<ByteString> Application::default_download_directory() const
{
    return ensure_downloads_directory();
}

ErrorOr<LexicalPath> Application::default_path_for_downloaded_file(ByteString const& file) const
{
    auto downloads_directory = TRY(default_download_directory());
    return m_file_downloader.free_destination(downloads_directory, Web::sanitize_suggested_download_filename(file));
}

NonnullRefPtr<Core::Promise<LexicalPath>> Application::path_for_downloaded_file(ByteString const& file) const
{
    if (browser_options().headless_mode.has_value()) {
        auto download_path = default_path_for_downloaded_file(file);
        if (download_path.is_error())
            return Core::Promise<LexicalPath>::rejected(download_path.release_error());
        return Core::Promise<LexicalPath>::resolved(download_path.release_value());
    }

    // NB: Suggest an absolute path whose name is free in the downloads directory, so that accepting the suggestion does
    //     not replace an existing file, and so that the dialog opens in the directory that was checked. A missing
    //     directory is not created for a suggestion, as the user may cancel or choose another one.
    auto suggested_filename = Web::sanitize_suggested_download_filename(file);
    auto suggested_file = suggested_filename.to_byte_string();
    if (auto downloads_directory = existing_downloads_directory(); !downloads_directory.is_error())
        suggested_file = m_file_downloader.free_destination(downloads_directory.value(), suggested_filename).string();

    return ask_user_for_download_path(suggested_file)->map<LexicalPath>([](auto& download_path) {
        return LexicalPath { download_path };
    });
}

NonnullRefPtr<Core::Promise<ByteString>> Application::ask_user_for_download_path(ByteString const&) const
{
    return Core::Promise<ByteString>::rejected(Error::from_errno(ECANCELED));
}

void Application::display_download_confirmation_dialog(StringView download_name, LexicalPath const& path) const
{
    outln("{} saved to: {}", download_name, path);
}

void Application::display_error_dialog(StringView error_message) const
{
    warnln("{}", error_message);
}

bool Application::supports_clipboard_type(ClipboardType type) const
{
    return type == ClipboardType::Text;
}

bool Application::supports_picture_in_picture() const
{
    return browser_options().headless_mode.has_value();
}

NonnullOwnPtr<NotificationBackend> Application::create_notification_backend()
{
    return make<NoOpNotificationBackend>();
}

OwnPtr<PictureInPictureWindow> Application::create_picture_in_picture_window(WebContentPage& requesting_page, CanonicalTraversable& traversable, Gfx::IntSize video_size)
{
    if (!browser_options().headless_mode.has_value())
        return {};

    // Every view in a headless browser is a HeadlessWebView.
    auto& requesting_view = static_cast<HeadlessWebView&>(requesting_page.view());
    return HeadlessWebView::create_picture_in_picture_window(requesting_view, traversable, video_size);
}

Utf16String Application::clipboard_text(ClipboardType) const
{
    for (auto const& representation : m_clipboard.system_clipboard_representations) {
        if (representation.name == "text/plain"sv) {
            if (auto const* data = representation.data.get_pointer<ByteString>())
                return Utf16String::from_utf8(*data);
        }
    }
    return {};
}

void Application::set_clipboard_text(String text, ClipboardType)
{
    m_clipboard = Web::Clipboard::SystemClipboardItem {
        .system_clipboard_representations = {
            {
                .name = "text/plain"_string,
                .data = text.to_byte_string(),
            },
        },
    };
}

NonnullRefPtr<Core::Promise<Application::BrowsingDataSizes>> Application::estimate_browsing_data_size_accessed_since(UnixDateTime since)
{
    auto promise = Core::Promise<BrowsingDataSizes>::construct();

    m_request_server_manager->estimate_cache_size_accessed_since(since)
        ->when_resolved([this, promise, since](Requests::CacheSizes cache_sizes) {
            auto cookie_sizes = m_default_session->cookie_jar->estimate_storage_size_accessed_since(since);
            auto storage_sizes = m_default_session->storage_jar->estimate_storage_size_accessed_since(since);
            if (auto& store = m_default_session->file_system_store) {
                auto file_system_sizes = store->estimate_storage_size_modified_since(since);
                storage_sizes.since_requested_time += file_system_sizes.since_requested_time;
                storage_sizes.total += file_system_sizes.total;
            }
            auto indexed_db_sizes = m_default_session->indexed_db_store
                ? m_default_session->indexed_db_store->estimate_size_written_since(since)
                : Requests::CacheSizes {};
            auto service_worker_sizes = m_default_session->service_worker_store
                ? m_default_session->service_worker_store->estimate_size_written_since(since)
                : Requests::CacheSizes {};
            if (auto& store = m_default_session->service_worker_cache_store) {
                auto cache_storage_sizes = store->estimate_size_written_since(since);
                service_worker_sizes.since_requested_time += cache_storage_sizes.since_requested_time;
                service_worker_sizes.total += cache_storage_sizes.total;
            }

            BrowsingDataSizes sizes;

            sizes.cache_size_since_requested_time = cache_sizes.since_requested_time;
            sizes.total_cache_size = cache_sizes.total;

            sizes.site_data_size_since_requested_time = cookie_sizes.since_requested_time + storage_sizes.since_requested_time + indexed_db_sizes.since_requested_time + service_worker_sizes.since_requested_time;
            sizes.total_site_data_size = cookie_sizes.total + storage_sizes.total + indexed_db_sizes.total + service_worker_sizes.total;

            promise->resolve(sizes);
        })
        .when_rejected([promise](Error& error) {
            promise->reject(move(error));
        });

    return promise;
}

static void clear_http_memory_caches()
{
    WebContentClient::for_each_client([](WebContentClient& client) {
        client.async_clear_http_memory_cache(false, [](IPC::ReplyOr<void>) { });
        return IterationDecision::Continue;
    });
}

NonnullRefPtr<Core::Promise<Empty>> Application::clear_browsing_data(ClearBrowsingDataOptions const& options)
{
    RefPtr<Core::Promise<Empty>> cache_clear;
    bool failed = false;

    if (options.delete_cached_files == ClearBrowsingDataOptions::Delete::Yes)
        cache_clear = m_request_server_manager->clear_cache(options.since, { .all_private_sessions = true });

    auto for_each_session = [&](auto const& callback) {
        callback(*m_default_session);
        auto private_sessions = m_replaced_private_sessions;
        private_sessions.append(m_private_session);
        for (auto const& weak_session : private_sessions) {
            if (auto session = weak_session.strong_ref())
                callback(*session);
        }
    };

    if (options.delete_history == ClearBrowsingDataOptions::Delete::Yes) {
        for_each_session([&](BrowsingSession& session) {
            if (!session.devtools_site_store->remove_saved_since(options.since))
                failed = true;
        });
        if (auto result = CrashReportStore::the().remove_websites_saved_since(options.since); result.is_error()) {
            dbgln("Unable to remove the websites of crash reports: {}", result.error());
            failed = true;
        }
        CrashReportOutbox::the().reports_changed();
    }

    if (options.delete_download_history == ClearBrowsingDataOptions::Delete::Yes) {
        if (!m_file_downloader.remove_inactive_downloads_created_since(options.since, { .all_private_sessions = true }))
            failed = true;
    }

    if (options.delete_site_data == ClearBrowsingDataOptions::Delete::Yes) {
        // A failure in one store shouldn't prevent clearing the others.
        for_each_session([&](BrowsingSession& session) {
            if (auto result = session.cookie_jar->expire_cookies_accessed_since(options.since); result.is_error()) {
                dbgln("Unable to clear cookies: {}", result.error());
                failed = true;
            }
            if (!session.storage_jar->remove_items_accessed_since(options.since))
                failed = true;
            if (auto result = session.hsts_store->remove_policies_observed_since(options.since); result.is_error()) {
                dbgln("Unable to clear HSTS policies: {}", result.error());
                failed = true;
            }
            session.authentication_store.remove_entries_created_since(options.since);
            if (auto& store = session.file_system_store; store && !store->remove_storage_keys_modified_since(options.since))
                failed = true;
            if (!IndexedDBRegistry::the().clear_site_data_since(session, options.since))
                failed = true;
            if (!session.service_worker_registry->clear_site_data_since(options.since))
                failed = true;
        });
    }

    // The UI owns history and closed sessions. Wait for it and any pending cache clear
    // before inviting the user to retry, even if a different store has already failed.
    auto promise = Core::Promise<Empty>::construct();
    auto history_done = [promise, cache_clear, failed](bool history_cleared) {
        auto finish = [promise, failed = failed || !history_cleared] {
            if (failed)
                promise->reject(Error::from_string_literal("Could not clear browsing data"));
            else
                promise->resolve({});
        };
        if (cache_clear) {
            cache_clear->when_resolved([finish](Empty) { finish(); })
                .when_rejected([promise](Error& error) { promise->reject(move(error)); });
        } else {
            Core::deferred_invoke(move(finish));
        }
    };
    if (options.delete_history == ClearBrowsingDataOptions::Delete::Yes)
        clear_history_since(options.since, move(history_done));
    else
        history_done(true);

    return promise;
}

void Application::initialize_page_options()
{
    m_user_agent_string = MUST(String::from_utf8(m_web_content_options.user_agent_preset.has_value()
            ? *WebView::user_agents.get(*m_web_content_options.user_agent_preset)
            : Web::default_user_agent));
    update_ui_process_loader_config();
    m_scripting_enabled = m_browser_options.disable_scripting == DisableScripting::No;
    m_blocks_pop_ups = m_browser_options.allow_popups == AllowPopups::No;
    update_website_color_scheme();

    create_platform_actions();
}

void Application::set_preferred_contrast(Web::CSS::PreferredContrast contrast)
{
    m_contrast = contrast;
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.preferred_contrast_changed();
        return IterationDecision::Continue;
    });
}

void Application::platform_contrast_preference_changed()
{
    // Only Auto follows the platform.
    if (m_contrast != Web::CSS::PreferredContrast::Auto)
        return;
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.preferred_contrast_changed();
        return IterationDecision::Continue;
    });
}

void Application::set_preferred_motion(Web::CSS::PreferredMotion motion)
{
    m_motion = motion;
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.preferred_motion_changed();
        return IterationDecision::Continue;
    });
    send_motion_preference_to_compositor();
}

void Application::platform_motion_preference_changed()
{
    // Only Auto follows the platform.
    if (m_motion != Web::CSS::PreferredMotion::Auto)
        return;
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.preferred_motion_changed();
        return IterationDecision::Continue;
    });
    send_motion_preference_to_compositor();
}

void Application::set_user_agent_string(String user_agent)
{
    m_user_agent_string = move(user_agent);
    update_ui_process_loader_config();
    WorkerAgentManager::the().update_user_agent(m_user_agent_string);
    update_page_options();
    clear_http_memory_caches();
}

void Application::set_navigator_compatibility_mode(Web::NavigatorCompatibilityMode mode)
{
    m_navigator_compatibility_mode = mode;
    WorkerAgentManager::the().update_navigator_compatibility_mode(m_navigator_compatibility_mode);
    update_page_options();
    clear_http_memory_caches();
}

void Application::update_page_options()
{
    WebContentClient::for_each_client([&](WebContentClient& client) {
        client.for_each_page([&](WebContentPage& page) {
            send_page_options(page);
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

void Application::set_scripting_enabled(bool enabled)
{
    m_scripting_enabled = enabled;
    update_page_options();
}

void Application::set_blocks_pop_ups(bool blocks)
{
    m_blocks_pop_ups = blocks;
    update_page_options();
}

void Application::set_shows_line_box_borders(bool shows)
{
    m_shows_line_box_borders = shows;
    update_page_options();
}

void Application::set_shows_caret_hit_test_debug_overlay(bool shows)
{
    m_shows_caret_hit_test_debug_overlay = shows;
    update_page_options();
}

void Application::set_shows_compositor_layers(bool shows)
{
    m_shows_compositor_layers = shows;
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.update_ui_overlays();
        // The compositor says nothing of layers that it has described to the developer tools, until they change.
        view.tell_of_compositor_layers_with_owners_of_nodes();
        return IterationDecision::Continue;
    });
}

// The options every page hosting the tab's document runs with.
void Application::apply_view_options(Badge<ViewImplementation>, WebContentPage& page)
{
    apply_content_blocking_policy(page);
    send_page_options(page);
}

PageOptions Application::page_options() const
{
    return {
        .user_agent = m_user_agent_string,
        .navigator_compatibility_mode = m_navigator_compatibility_mode,
        .scripting_enabled = m_scripting_enabled,
        .blocks_pop_ups = m_blocks_pop_ups,
        .shows_line_box_borders = m_shows_line_box_borders,
        .shows_caret_hit_test_debug_overlay = m_shows_caret_hit_test_debug_overlay,
    };
}

void Application::send_page_options(WebContentPage& page)
{
    page.async_set_page_options(page_options());
}

bool Application::sites_can_ask_for_location() const
{
    // NB: Tests and WebDriver sessions get their positions from emulation, so they need no provider.
    auto has_location_source = Core::GeolocationProvider::is_available() || web_content_options().is_test_mode == IsTestMode::Yes
        || browser_options().webdriver_browser_endpoint.has_value();
    return settings().permission_policy(Web::Permissions::PermissionName::Geolocation) == PermissionPolicy::Ask && has_location_source;
}

void Application::permissions_changed(Badge<ApplicationPermissionManagerObserver>, PermissionManager const& manager)
{
    // A revoked site loses what it was using before its pages hear of the change.
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (view.session().permission_manager.ptr() == &manager)
            view.revoke_geolocation_without_permission();
        return IterationDecision::Continue;
    });
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.session().permission_manager.ptr() == &manager)
            client.update_capture_permissions();
        return IterationDecision::Continue;
    });

    // Each process hears only about the sites it asked about, which are sites it shows.
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.session().permission_manager.ptr() == &manager)
            client.async_set_permission_snapshot(manager.snapshot_for(client.permission_origins()));
        return IterationDecision::Continue;
    });
    WorkerAgentManager::the().update_permission_snapshot(manager);

    schedule_permission_expiry();
}

void Application::schedule_permission_expiry()
{
    Optional<UnixDateTime> deadline;
    auto consider = [&](PermissionManager const& manager) {
        if (auto next = manager.next_deadline(); next.has_value() && (!deadline.has_value() || *next < *deadline))
            deadline = next;
    };
    consider(*m_default_session->permission_manager);
    if (auto private_session = m_private_session.strong_ref())
        consider(*private_session->permission_manager);

    if (!deadline.has_value()) {
        if (m_permission_expiry_timer)
            m_permission_expiry_timer->stop();
        return;
    }

    auto delay = max(*deadline - UnixDateTime::now(), AK::Duration::zero());
    if (!m_permission_expiry_timer) {
        m_permission_expiry_timer = Core::Timer::create_single_shot(AK::Duration::zero(), [this] {
            m_default_session->permission_manager->run_expiry();
            if (auto private_session = m_private_session.strong_ref())
                private_session->permission_manager->run_expiry();
            schedule_permission_expiry();
        });
    }
    // NB: The timer's resolution is a millisecond, so wait one more to land at or after the deadline.
    m_permission_expiry_timer->restart(delay + AK::Duration::from_milliseconds(1));
}

void Application::permission_settings_changed(Badge<ApplicationSettingsObserver>)
{
    update_permission_defaults();
}

void Application::update_os_location_authorization()
{
    auto denied = m_geolocation_provider && m_geolocation_provider->authorization() == Core::GeolocationAuthorization::Denied;
    m_default_session->permission_manager->set_os_denies_geolocation(denied);
}

Core::GeolocationAuthorization Application::geolocation_authorization()
{
    if (!sites_can_ask_for_location())
        return Core::GeolocationAuthorization::Unknown;
    auto provider = ensure_geolocation_provider();
    if (provider.is_error())
        return Core::GeolocationAuthorization::Unknown;
    return provider.value()->authorization();
}

void Application::update_permission_defaults()
{
    // A private session reads its defaults from the ordinary one.
    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        auto state = [&]() {
            switch (settings().permission_policy(name)) {
            case PermissionPolicy::Ask:
                return name == Web::Permissions::PermissionName::Geolocation && !sites_can_ask_for_location()
                    ? Web::Permissions::EffectiveState::Denied
                    : Web::Permissions::EffectiveState::Prompt;
            case PermissionPolicy::Block:
                return Web::Permissions::EffectiveState::Denied;
            }
            VERIFY_NOT_REACHED();
        }();

        m_default_session->permission_manager->set_global_default(name, state);
    }
}

void Application::languages_changed(Badge<ApplicationSettingsObserver>)
{
    WorkerAgentManager::the().update_preferred_languages(m_settings->languages());
    update_ui_process_loader_config();
}

void Application::global_privacy_control_changed(Badge<ApplicationSettingsObserver>)
{
    update_ui_process_loader_config();
}

void Application::update_ui_process_loader_config()
{
    Web::update_loader_config([&](auto& config) {
        config.user_agent = m_user_agent_string;
        config.preferred_languages = m_settings->languages();
        config.enable_global_privacy_control = m_settings->global_privacy_control() == GlobalPrivacyControl::Yes;
        config.network_prediction_enabled = m_network_prediction_enabled;
    });
}

// NB: An extension that loads again sets the same proxies once more, and no request may go out without them meanwhile.
void Application::update_proxy_configuration_set_by_extension()
{
    if (m_extension_loads_again)
        return;
    if (m_proxy_configuration_may_have_changed) {
        m_proxy_configuration_may_have_changed = false;
        m_proxy_configuration_set_by_extension = Extension::proxy_configuration_set_by_extension();
        request_server_manager().proxy_configuration_changed();
    }
    // NB: A WebRTCClient keeps the network access that it was launched with, so the next one gets what holds now.
    if (auto may_use_network = webrtc_may_use_network(); may_use_network != m_webrtc_may_use_network) {
        m_webrtc_may_use_network = may_use_network;
        terminate_webrtc_client_processes();
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/types/BrowserSetting/onChange
void Application::extension_settings_may_have_changed()
{
    if (!m_extension_registry)
        return;
    m_extension_registry->keep_browser_settings();
    auto changed = m_extension_registry->take_changed_settings();
    if (changed.is_empty())
        return;
    if (auto enabled = ExtensionRegistry::network_prediction_enabled(); enabled != m_network_prediction_enabled) {
        m_network_prediction_enabled = enabled;
        update_ui_process_loader_config();
        ViewImplementation::for_each_view([](ViewImplementation& view) {
            view.network_prediction_changed();
            return IterationDecision::Continue;
        });
    }
    if (changed.contains_slow("proxy.settings"sv))
        m_proxy_configuration_may_have_changed = true;
    update_proxy_configuration_set_by_extension();
    auto event_name = "settings.onChange"_string;
    for (auto const& setting : changed) {
        for (auto const& extension : m_extension_registry->extensions()) {
            auto arguments = extension->setting_change_event(setting);
            if (!arguments.has_value())
                continue;
            WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) { page.async_deliver_extension_event(id, {}, 0, event_name, *arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        }
    }
}

String Application::user_agent_string() const
{
    return m_user_agent_string;
}

Web::NavigatorCompatibilityMode Application::navigator_compatibility_mode() const
{
    return m_navigator_compatibility_mode;
}

static Web::CSS::PreferredColorScheme preferred_color_scheme_for(ThemePreference preference)
{
    switch (preference) {
    case ThemePreference::System:
        return Web::CSS::PreferredColorScheme::Auto;
    case ThemePreference::Light:
        return Web::CSS::PreferredColorScheme::Light;
    case ThemePreference::Dark:
        return Web::CSS::PreferredColorScheme::Dark;
    }
    VERIFY_NOT_REACHED();
}

Web::CSS::PreferredColorScheme Application::interface_color_scheme() const
{
    return preferred_color_scheme_for(m_settings->appearance().interface_theme);
}

void Application::set_browser_system_theme(Core::AnonymousBuffer const& theme)
{
    if (!theme.is_valid() || (m_browser_system_theme.is_valid() && m_browser_system_theme.bytes() == theme.bytes()))
        return;
    m_browser_system_theme = theme;
    for (auto const& extension : extension_registry().extensions()) {
        if (auto* background_page = extension->background_page())
            background_page->browser_system_theme_did_change();
    }
}

void Application::update_website_color_scheme()
{
    auto const& appearance = m_settings->appearance();
    auto color_scheme = preferred_color_scheme_for(appearance.website_color_scheme);
    if (color_scheme == m_color_scheme)
        return;
    m_color_scheme = color_scheme;

    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.preferred_color_scheme_changed();
        return IterationDecision::Continue;
    });
}

void Application::appearance_changed(Badge<ApplicationSettingsObserver>)
{
    update_website_color_scheme();
    platform_scrollbar_visibility_changed();
}

void Application::tab_settings_changed(Badge<ApplicationSettingsObserver>)
{
    update_tabs_display();

    if (keeps_spare_web_content_process()) {
        launch_spare_web_content_process();
        return;
    }

    // A spare hosts no page, so it closes as the process of a tab does once its last page is closed.
    if (auto spare = move(m_spare_web_content_process); spare && spare->is_open())
        spare->close_server_if_unused();
}

void Application::background_networking_settings_changed(Badge<ApplicationSettingsObserver>)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (m_update_checker)
        m_update_checker->settings_changed();
#endif

    if (!m_settings->automatic_filter_list_updates_allowed()) {
        m_pending_content_blocker_list_updates.remove_all_matching([](auto const& update) { return update.trigger == ContentBlockerListUpdateTrigger::Automatic; });
        if (m_active_content_blocker_list_update.has_value() && m_active_content_blocker_list_update->trigger == ContentBlockerListUpdateTrigger::Automatic)
            stop_current_content_blocker_list_update_and_continue();
        return;
    }

    start_content_blocker_list_update(ContentBlockerListUpdateTrigger::Automatic);
}

bool Application::content_blocking_enabled() const
{
    return m_browser_options.enable_content_blocker == EnableContentBlocker::Yes && m_settings->content_blocker_enabled();
}

bool Application::has_content_blocking_rules() const
{
    return m_content_blocker_list_buffer.has_value() && m_content_blocker_list_buffer->size() > 0;
}

void Application::apply_content_blocking_policy(WebContentPage& page)
{
    auto disabled_sites = m_settings->content_blocker_disabled_sites().values();
    page.async_set_content_blocking_policy(content_blocking_enabled(), disabled_sites);
}

void Application::content_blocker_settings_changed(Badge<ApplicationSettingsObserver>)
{
    apply_content_blocker_settings();
}

void Application::apply_content_blocker_settings()
{
    rebuild_content_blocker_list_paths();
    bool rules_changed = false;

    if (auto result = load_content_blocker_lists(); result.is_error())
        warnln("Unable to apply content blocker settings: {}", result.error());
    else
        rules_changed = result.release_value();

    auto enabled = content_blocking_enabled();
    auto disabled_sites = m_settings->content_blocker_disabled_sites().values();

    WebContentClient::for_each_client([&](WebContentClient& client) {
        client.for_each_page([&](WebContentPage& page) {
            client.async_set_content_blocking_policy(page.id(), enabled, disabled_sites);
            return IterationDecision::Continue;
        });
        if (rules_changed)
            send_content_blockers(client);
        return IterationDecision::Continue;
    });
    ViewImplementation::for_each_view([](ViewImplementation& view) {
        view.notify_content_blocking_changed();
        return IterationDecision::Continue;
    });
}

bool Application::content_blocker_list_update_in_progress() const
{
    return m_active_content_blocker_list_update.has_value() || !m_pending_content_blocker_list_updates.is_empty();
}

void Application::update_content_blocker_lists(Badge<SettingsUI>)
{
    start_content_blocker_list_update(ContentBlockerListUpdateTrigger::UserInitiated);
}

void Application::download_content_blocker_list_if_needed(Badge<Application, SettingsUI>, StringView identifier)
{
    if (content_blocker_list_last_updated_at(identifier).has_value())
        return;
    start_content_blocker_list_update(ContentBlockerListUpdateTrigger::UserInitiated, identifier);
}

// The shared actions that depend on the page follow the active view, whichever tab or window made it the active one.
void Application::set_spell_checker(OwnPtr<SpellChecker> spell_checker)
{
    m_spell_checker = move(spell_checker);
}

void Application::set_translator(OwnPtr<Translator> translator)
{
    m_translator = move(translator);
    if (!m_translator)
        return;
    m_translator->on_languages_changed = [] {
        ViewImplementation::for_each_view([](ViewImplementation& view) {
            view.page_translation().did_change_installed_languages();
            return IterationDecision::Continue;
        });
    };
}

CaptureAuthorizer& Application::capture_authorizer()
{
    if (!m_capture_authorizer)
        m_capture_authorizer = create_capture_authorizer();
    return *m_capture_authorizer;
}

DefaultBrowser& Application::default_browser()
{
    if (m_default_browser)
        return *m_default_browser;

    m_default_browser = create_default_browser();
    m_default_browser->on_status_change = [] {
        WebContentClient::for_each_client([](WebContentClient& client) {
            client.for_each_page([](WebContentPage& page) {
                if (auto* settings_ui = as_if<SettingsUI>(page.web_ui().ptr()))
                    settings_ui->default_browser_status_changed({});
                return IterationDecision::Continue;
            });
            return IterationDecision::Continue;
        });
    };
    return *m_default_browser;
}

ErrorOr<NonnullRawPtr<Core::GeolocationProvider>> Application::ensure_geolocation_provider()
{
    if (!m_geolocation_provider) {
        if (!should_use_os_geolocation())
            return Error::from_string_literal("The OS location provider is disabled");
        m_geolocation_provider = TRY(Core::GeolocationProvider::create());
        m_geolocation_provider->on_authorization_change = [this] { update_os_location_authorization(); };
        update_os_location_authorization();
    }

    return NonnullRawPtr { *m_geolocation_provider };
}

static Core::GeolocationError geolocation_provider_unavailable_error(Error const& error)
{
    return { Core::GeolocationError::Type::PositionUnavailable, MUST(String::from_utf8(error.string_literal())) };
}

ErrorOr<Core::GeolocationProvider::RequestId, Core::GeolocationError> Application::request_geolocation_position(Core::GeolocationProvider::SuccessCallback on_success, Core::GeolocationProvider::ErrorCallback on_error)
{
    auto provider = ensure_geolocation_provider();
    if (provider.is_error())
        return geolocation_provider_unavailable_error(provider.error());

    return provider.value()->request_current_position(move(on_success), move(on_error));
}

void Application::cancel_geolocation_position_request(Core::GeolocationProvider::RequestId request_id)
{
    if (!m_geolocation_provider)
        return;

    m_geolocation_provider->cancel_current_position_request(request_id);
}

ErrorOr<Core::GeolocationProvider::WatchId, Core::GeolocationError> Application::start_watching_geolocation_position(Core::GeolocationProvider::SuccessCallback on_success, Core::GeolocationProvider::ErrorCallback on_error)
{
    auto provider = ensure_geolocation_provider();
    if (provider.is_error())
        return geolocation_provider_unavailable_error(provider.error());

    return provider.value()->start_watching_position(move(on_success), move(on_error));
}

void Application::stop_watching_geolocation_position(Core::GeolocationProvider::WatchId watch_id)
{
    if (!m_geolocation_provider)
        return;

    m_geolocation_provider->stop_watching_position(watch_id);
}

ErrorOr<void> Application::toggle_devtools_enabled()
{
    if (m_bound_devtools_port.has_value()) {
        m_devtools_client.clear();
        devtools_server().stop_listening();
        m_bound_devtools_port.clear();
        on_devtools_disabled();
    } else {
        TRY(launch_devtools_server());
    }

    return {};
}

void Application::refresh_tab_list()
{
    if (!m_devtools)
        return;
    m_devtools->refresh_tab_list();
}

void Application::view_was_destroyed(u64 view_id)
{
    if (m_devtools)
        m_devtools->view_closed(view_id);
}

Optional<Application::TimeZoneFile> Application::system_time_zone_file()
{
#if defined(AK_OS_WINDOWS)
    return {};
#else
    if (Core::Environment::has("TZ"sv))
        return {};
    auto path = FileSystem::real_path("/etc/localtime"sv);
    if (path.is_error())
        return {};
    auto status = Core::System::stat(path.value());
    if (status.is_error())
        return {};
    return TimeZoneFile {
        .path = path.release_value(),
        .device = static_cast<u64>(status.value().st_dev),
        .inode = static_cast<u64>(status.value().st_ino),
        .changed_at = static_cast<i64>(status.value().st_ctime),
    };
#endif
}

void Application::send_system_time_zone_to(WebContentClient& client)
{
    // A process started with a time zone of its own keeps that one.
    if (web_content_options().default_time_zone.has_value())
        return;

    // We aren't told of every change, so look again for each process. But if /etc/localtime is a copy, finding its name
    // takes a search through every time zone file of the system, so don't repeat that for an unchanged file.
    auto time_zone_file = system_time_zone_file();
    if (!time_zone_file.has_value() || time_zone_file != m_system_time_zone_file)
        system_time_zone_did_change();

    client.async_set_system_time_zone(*m_system_time_zone);
}

void Application::system_time_zone_did_change()
{
    if (web_content_options().default_time_zone.has_value())
        return;

    m_system_time_zone_file = system_time_zone_file();
    Unicode::clear_system_time_zone_cache();
    auto time_zone = Unicode::current_time_zone();
    if (m_system_time_zone == time_zone)
        return;

    m_system_time_zone = move(time_zone);
    WebContentClient::for_each_client([&](WebContentClient& client) {
        client.async_set_system_time_zone(*m_system_time_zone);
        return IterationDecision::Continue;
    });
}

Optional<Core::TimeZoneWatcher&> Application::time_zone_watcher()
{
    if (m_time_zone_watcher != nullptr)
        return *m_time_zone_watcher;
    return {};
}

Optional<DevTools::DevToolsDelegate::TargetProcess> Application::target_process(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value() || !view->has_traversable())
        return {};
    auto page = view->traversable().display_page();
    if (!page || !page->is_open())
        return {};
    auto const& key = page->client().isolation_key();
    return TargetProcess { .process_id = static_cast<i64>(page->client().child_id()), .is_privileged = key.has_value() && key->is_privileged() };
}

Optional<String> Application::extension_id_for_source(StringView source) const
{
    if (!m_extension_registry || !source.starts_with("moz-extension://"sv))
        return {};
    auto url = URL::Parser::basic_parse(source);
    if (!url.has_value() || !url->host().has_value())
        return {};
    if (auto extension = m_extension_registry->find_by_uuid(url->serialized_host()))
        return extension->id();
    return {};
}

Vector<DevTools::TabDescription> Application::tab_list() const
{
    Vector<DevTools::TabDescription> tabs;

    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (auto owner = view.owner_view_id(); owner.has_value()) {
            auto* popup = m_extension_popups.get(*owner).value_or(nullptr);
            if (!view.is_extension_popup() || !popup)
                return IterationDecision::Continue;
            auto extension = m_extension_registry->find_by_id(popup->extension_id());
            auto title = MUST(String::formatted("{} (popup)", extension ? extension->name() : popup->extension_id()));
            tabs.empend(view.view_id(), move(title), view.url().to_string());
        } else {
            tabs.empend(view.view_id(), view.title().to_well_formed_utf8(), view.url().to_string());
        }
        return IterationDecision::Continue;
    });

    return tabs;
}

Vector<DevTools::CSSProperty> Application::css_property_list() const
{
    Vector<DevTools::CSSProperty> property_list;

    for (auto const& entry : Web::CSS::property_list()) {
        DevTools::CSSProperty property;
        property.name = MUST(String::from_utf8(entry.name));
        property.is_inherited = entry.is_inherited;
        property_list.append(move(property));
    }

    return property_list;
}

void Application::reload_tab(u64 view_id, bool bypass_cache) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->reload(bypass_cache ? BypassCache::Yes : BypassCache::No);
}

void Application::navigate_tab(u64 view_id, String const& url) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    auto parsed_url = sanitize_url(url, Application::settings().search_engine_settings().engine);
    if (!parsed_url.has_value())
        return;

    view->load_from_browser_ui(*parsed_url);
}

void Application::traverse_the_history_by_delta(u64 view_id, int delta) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->traverse_the_history_by_delta(delta);
}

Vector<HTTP::Cookie::Cookie> Application::cookies(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return {};

    return view->session().cookie_jar->get_all_cookies_for_host(view->url());
}

ErrorOr<void> Application::set_cookie(u64 view_id, Optional<HTTP::Cookie::Cookie> old_cookie, HTTP::Cookie::Cookie cookie) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return Error::from_string_literal("Unable to locate tab");

    Optional<CookieStorageKey> old_key;
    if (old_cookie.has_value())
        old_key = CookieStorageKey { old_cookie->name, old_cookie->domain, old_cookie->host_only, old_cookie->path, old_cookie->partition_key };

    TRY(view->session().cookie_jar->set_cookie_from_devtools(view->url(), move(old_key), move(cookie)));
    return {};
}

void Application::delete_cookies(u64 view_id, Vector<HTTP::Cookie::Cookie> cookies) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    for (auto const& cookie : cookies)
        view->session().cookie_jar->delete_cookie({ cookie.name, cookie.domain, cookie.host_only, cookie.path, cookie.partition_key });
}

String Application::saved_site_state(u64 view_id, String const& site) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    return view.has_value() ? view->session().devtools_site_store->state(site) : String {};
}

ErrorOr<void> Application::save_site_state(u64 view_id, String const& site, String const& state) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return Error::from_string_literal("Unable to locate tab");
    return view->session().devtools_site_store->save(site, state);
}

void Application::listen_for_host_cookie_changes(u64 view_id, OnHostCookieChange on_host_cookie_change) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->listen_for_host_cookie_changes(move(on_host_cookie_change));
}

void Application::stop_listening_for_host_cookie_changes(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->stop_listening_for_host_cookie_changes();
}

static ErrorOr<Optional<String>> storage_set_result_to_error_or_old_value(StorageSetResult result)
{
    if (result.has<StorageOperationError>())
        return Error::from_string_literal("Unable to store more than the storage quota");

    auto old_value = result.get<Optional<Utf16String>>();
    if (!old_value.has_value())
        return Optional<String> {};
    return old_value->to_utf8();
}

void Application::inspect_storage(u64 view_id, Web::StorageAPI::StorageEndpointType storage_endpoint, OnStorageItemsReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->inspect_storage(storage_endpoint, move(on_complete));
}

// The jar a tab's storage of this kind lives in: session storage belongs to the tab's traversable, local storage to
// its browsing session. Every DevTools edit goes through the jar, like every other write, so the pages mirroring the
// bottle hear of it the same way.
static ErrorOr<StorageJar*> storage_jar_for_devtools(ViewImplementation& view, Web::StorageAPI::StorageEndpointType storage_endpoint)
{
    if (storage_endpoint == Web::StorageAPI::StorageEndpointType::SessionStorage) {
        if (!view.has_traversable())
            return Error::from_string_literal("Unable to locate session storage");
        return &view.traversable().session_storage();
    }
    return view.session().storage_jar.ptr();
}

// The bottle the pages of a DevTools storage host keep their storage in: the host names an origin, and the key is
// that origin's, the way every page names it.
static ErrorOr<String> storage_key_for_devtools_host(String const& host)
{
    auto storage_key = DevTools::storage_key_for_host(host);
    if (!storage_key.has_value())
        return Error::from_string_literal("Storage host is not available");
    return storage_key.release_value();
}

ErrorOr<Optional<String>> Application::set_storage_item(u64 view_id, Web::StorageAPI::StorageEndpointType storage_endpoint, String const& host, String const& key, String const& value) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return Error::from_string_literal("Unable to locate tab");

    auto* storage_jar = TRY(storage_jar_for_devtools(*view, storage_endpoint));
    auto storage_key = TRY(storage_key_for_devtools_host(host));
    return TRY(storage_set_result_to_error_or_old_value(storage_jar->set_item(storage_endpoint, storage_key, Utf16String::from_utf8(key), Utf16String::from_utf8(value))));
}

ErrorOr<Optional<String>> Application::remove_storage_item(u64 view_id, Web::StorageAPI::StorageEndpointType storage_endpoint, String const& host, String const& key) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return Error::from_string_literal("Unable to locate tab");

    auto* storage_jar = TRY(storage_jar_for_devtools(*view, storage_endpoint));
    auto storage_key = TRY(storage_key_for_devtools_host(host));
    auto key_utf16 = Utf16String::from_utf8(key);
    auto old_value = storage_jar->get_item(storage_endpoint, storage_key, key_utf16);
    if (!old_value.has_value())
        return Optional<String> {};

    storage_jar->remove_item(storage_endpoint, storage_key, key_utf16);
    return old_value->to_utf8();
}

ErrorOr<void> Application::clear_storage(u64 view_id, Web::StorageAPI::StorageEndpointType storage_endpoint, String const& host) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return Error::from_string_literal("Unable to locate tab");

    auto* storage_jar = TRY(storage_jar_for_devtools(*view, storage_endpoint));
    auto storage_key = TRY(storage_key_for_devtools_host(host));
    storage_jar->clear_storage_key(storage_endpoint, storage_key);
    return {};
}

u64 Application::add_storage_change_listener(u64 view_id, OnStorageChange on_storage_change) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        return view->add_storage_change_listener(move(on_storage_change));
    return 0;
}

void Application::remove_storage_change_listener(u64 view_id, u64 listener_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->remove_storage_change_listener(listener_id);
}

static void inspect_indexed_databases(u64 view_id, Web::IndexedDB::InspectionRequest request, String const& host, JsonValue names, JsonValue options, DevTools::DevToolsDelegate::OnIndexedDBInspectionComplete on_complete)
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->inspect_indexed_databases(request, host, move(names), move(options), move(on_complete));
}

void Application::inspect_indexed_database_storage(u64 view_id, OnIndexedDBInspectionComplete on_complete) const
{
    inspect_indexed_databases(view_id, Web::IndexedDB::InspectionRequest::InspectStorage, {}, {}, {}, move(on_complete));
}

void Application::inspect_indexed_database_objects(u64 view_id, String const& host, Optional<JsonArray> names, JsonObject options, OnIndexedDBInspectionComplete on_complete) const
{
    inspect_indexed_databases(view_id, Web::IndexedDB::InspectionRequest::InspectObjects, host, names.has_value() ? JsonValue { names.release_value() } : JsonValue {}, move(options), move(on_complete));
}

void Application::delete_indexed_database(u64 view_id, String const& host, String const& name, OnIndexedDBInspectionComplete on_complete) const
{
    inspect_indexed_databases(view_id, Web::IndexedDB::InspectionRequest::DeleteDatabase, host, name, {}, move(on_complete));
}

void Application::clear_indexed_database_object_store(u64 view_id, String const& host, String const& name, OnIndexedDBInspectionComplete on_complete) const
{
    inspect_indexed_databases(view_id, Web::IndexedDB::InspectionRequest::ClearObjectStore, host, name, {}, move(on_complete));
}

void Application::delete_indexed_database_record(u64 view_id, String const& host, String const& name, OnIndexedDBInspectionComplete on_complete) const
{
    inspect_indexed_databases(view_id, Web::IndexedDB::InspectionRequest::DeleteRecord, host, name, {}, move(on_complete));
}

u64 Application::add_indexed_database_change_listener(u64 view_id, OnIndexedDatabaseChange on_indexed_database_change) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        return view->add_indexed_database_change_listener(move(on_indexed_database_change));
    return 0;
}

void Application::remove_indexed_database_change_listener(u64 view_id, u64 listener_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->remove_indexed_database_change_listener(listener_id);
}

void Application::inspect_accessibility_tree(u64 view_id, OnAccessibilityTreeInspectionComplete on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->inspect_accessibility_tree(move(on_complete));
}

void Application::inspect_dom_node(u64 view_id, DOMNodeProperties::Type property_type, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element, JsonObject options, OnDOMNodePropertiesReceived on_dom_node_properties) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_dom_node_properties({ property_type, {} });
        return;
    }

    view->inspect_dom_node(node_id, property_type, pseudo_element, move(options), move(on_dom_node_properties));
}

void Application::inspect_grid_layouts(u64 view_id, Web::UniqueNodeID root_node_id, OnGridLayoutsReceived on_grid_layouts_received) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_grid_layouts_received({});
        return;
    }

    view->inspect_grid_layouts(root_node_id, move(on_grid_layouts_received));
}

void Application::inspect_current_grid(u64 view_id, Web::UniqueNodeID node_id, OnCurrentGridReceived on_current_grid_received) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_current_grid_received({});
        return;
    }

    view->inspect_current_grid(node_id, move(on_current_grid_received));
}

void Application::inspect_current_flexbox(u64 view_id, Web::UniqueNodeID node_id, bool only_look_at_parents, OnCurrentFlexboxReceived on_current_flexbox_received) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_current_flexbox_received({});
        return;
    }

    view->inspect_current_flexbox(node_id, only_look_at_parents, move(on_current_flexbox_received));
}

void Application::clear_inspected_dom_node(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->clear_inspected_dom_node();
}

void Application::start_node_picker(u64 view_id, OnNodePickerEvent on_node_picker_event) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->start_node_picker(move(on_node_picker_event));
}

void Application::stop_node_picker(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->stop_node_picker();
}

void Application::clear_node_picker(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->clear_node_picker();
}

void Application::start_point_picker(u64 view_id, OnPointPickerEvent on_point_picker_event) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->start_point_picker(move(on_point_picker_event));
}

void Application::stop_point_picker(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->stop_point_picker();
}

void Application::listen_for_compositor_layers(u64 view_id, OnCompositorLayers on_compositor_layers) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->listen_for_compositor_layers(move(on_compositor_layers));
}

void Application::stop_listening_for_compositor_layers(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->stop_listening_for_compositor_layers();
}

void Application::set_compositor_layers_options(u64 view_id, CompositorLayersOptions options) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->set_compositor_layers_options(move(options));
}

void Application::reset_compositor_layer_raster_counts(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->reset_compositor_layer_raster_counts();
}

void Application::take_compositor_layer_picture(u64 view_id, u64 layer_id, u32 maximum_size, OnCompositorLayerPicture on_picture) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->take_compositor_layer_picture(layer_id, maximum_size, move(on_picture));
}

void Application::highlight_dom_node(u64 view_id, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->highlight_dom_node(node_id, pseudo_element);
}

void Application::clear_highlighted_dom_node(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->clear_highlighted_dom_node();
}

void Application::highlight_flexbox(u64 view_id, Web::UniqueNodeID node_id, JsonValue options) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->highlight_flexbox(node_id, move(options));
}

void Application::clear_flexbox_highlight(u64 view_id, Web::UniqueNodeID node_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->clear_flexbox_highlight(node_id);
}

void Application::highlight_grid(u64 view_id, Web::UniqueNodeID node_id, JsonValue options) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->highlight_grid(node_id, move(options));
}

void Application::clear_grid_highlight(u64 view_id, Web::UniqueNodeID node_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->clear_grid_highlight(node_id);
}

void Application::answer_request(u64 view_id, String const& request, OnRequestAnswered on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->answer_devtools_request(request, move(on_complete));
}

void Application::listen_for_dom_changes(u64 view_id, OnDOMChangesReceived on_dom_changes_received) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->listen_for_dom_changes(move(on_dom_changes_received));
}

void Application::stop_listening_for_dom_changes(u64 view_id) const
{
    if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
        view->stop_listening_for_dom_changes();
}

template<typename Edit>
static void edit_dom_node(u64 view_id, Application::OnDOMNodeEditComplete on_complete, Edit&& edit)
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    edit(*view, [on_complete = move(on_complete)](IPC::ReplyOr<Optional<Web::UniqueNodeID>> reply) {
        if (reply.is_error() || !reply.value().has_value())
            on_complete(Error::from_string_literal("Unable to find DOM node to edit"));
        else
            on_complete(*reply.value());
    });
}

void Application::get_dom_node_inner_html(u64 view_id, Web::UniqueNodeID node_id, OnDOMNodeHTMLReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->get_dom_node_inner_html(node_id, move(on_complete));
}

void Application::get_dom_node_outer_html(u64 view_id, Web::UniqueNodeID node_id, OnDOMNodeHTMLReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->get_dom_node_outer_html(node_id, move(on_complete));
}

void Application::set_dom_node_outer_html(u64 view_id, Web::UniqueNodeID node_id, String const& value, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.set_dom_node_outer_html(node_id, value, move(callback));
    });
}

void Application::set_dom_node_text(u64 view_id, Web::UniqueNodeID node_id, String const& value, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.set_dom_node_text(node_id, value, move(callback));
    });
}

void Application::set_dom_node_tag(u64 view_id, Web::UniqueNodeID node_id, Utf16FlyString const& value, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.set_dom_node_tag(node_id, value, move(callback));
    });
}

void Application::add_dom_node_attributes(u64 view_id, Web::UniqueNodeID node_id, ReadonlySpan<Attribute> replacement_attributes, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.add_dom_node_attributes(node_id, replacement_attributes, move(callback));
    });
}

void Application::replace_dom_node_attribute(u64 view_id, Web::UniqueNodeID node_id, Utf16FlyString const& name, ReadonlySpan<Attribute> replacement_attributes, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.replace_dom_node_attribute(node_id, name, replacement_attributes, move(callback));
    });
}

void Application::create_child_element(u64 view_id, Web::UniqueNodeID node_id, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.create_child_element(node_id, move(callback));
    });
}

void Application::insert_dom_node_before(u64 view_id, Web::UniqueNodeID node_id, Web::UniqueNodeID parent_node_id, Optional<Web::UniqueNodeID> sibling_node_id, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.insert_dom_node_before(node_id, parent_node_id, sibling_node_id, move(callback));
    });
}

void Application::clone_dom_node(u64 view_id, Web::UniqueNodeID node_id, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.clone_dom_node(node_id, move(callback));
    });
}

void Application::remove_dom_node(u64 view_id, Web::UniqueNodeID node_id, OnDOMNodeEditComplete on_complete) const
{
    edit_dom_node(view_id, move(on_complete), [&](auto& view, auto callback) {
        view.remove_dom_node(node_id, move(callback));
    });
}

void Application::retrieve_style_sheets(u64 view_id, OnStyleSheetsReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->list_style_sheets(move(on_complete));
}

void Application::retrieve_style_sheet_source(u64 view_id, Web::CSS::StyleSheetIdentifier const& style_sheet, OnStyleSheetSourceReceived on_style_sheet_source) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_style_sheet_source({});
        return;
    }

    view->request_style_sheet_source(style_sheet, move(on_style_sheet_source));
}

void Application::retrieve_sources(u64 view_id, OnSourcesReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->retrieve_devtools_sources(move(on_complete));
}

void Application::retrieve_source(u64 view_id, Web::HTML::ScriptRegistryIdentifier source_id, OnSourceReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->request_devtools_source(source_id, move(on_complete));
}

void Application::listen_for_sources(u64 view_id, OnSourceAvailable on_source_available) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_devtools_source_available = [on_source_available = move(on_source_available)](Web::HTML::ScriptRegistryDescription source) {
        on_source_available(move(source));
    };
}

void Application::stop_listening_for_sources(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_devtools_source_available = nullptr;
}

void Application::attach_debugger(u64 view_id, OnDebuggerPaused on_paused, OnDebuggerResumed on_resumed) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->attach_debugger(move(on_paused), move(on_resumed));
}

void Application::configure_debugger(u64 view_id, DebuggerConfiguration configuration) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->configure_debugger(configuration);
}

void Application::detach_debugger(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->detach_debugger();
}

void Application::interrupt_debugger(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->interrupt_debugger();
}

void Application::resume_debugger(u64 view_id, DebuggerResumeMode mode) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->resume_debugger(mode);
}

void Application::update_debugger_blackboxing(u64 view_id, Utf16String url, Vector<DebuggerBlackboxRange> ranges, DebuggerBlackboxingOperation operation) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    view->update_debugger_blackboxing(move(url), move(ranges), operation);
}

void Application::retrieve_debugger_environments(u64 view_id, u64 frame_id, OnDebuggerEnvironmentsReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }
    view->retrieve_debugger_environments(frame_id, move(on_complete));
}

void Application::evaluate_javascript_in_debugger_frame(u64 view_id, u64 frame_id, String const& source_text, OnDebuggerEvaluationComplete on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete("Unable to locate tab"_string);
        return;
    }
    view->evaluate_javascript_in_debugger_frame(frame_id, source_text, move(on_complete));
}

void Application::retrieve_debugger_object_properties(u64 view_id, u64 object_id, DebuggerObjectScope scope, OnDebuggerObjectPropertiesReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete("Unable to locate tab"_string);
        return;
    }
    view->retrieve_debugger_object_properties(object_id, scope, move(on_complete));
}

void Application::set_debugger_breakpoint(u64 view_id, DebuggerBreakpointLocation location, DebuggerBreakpointOptions options, OnDebuggerBreakpointOperationComplete on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }
    view->set_debugger_breakpoint(move(location), move(options), move(on_complete));
}

void Application::remove_debugger_breakpoint(u64 view_id, DebuggerBreakpointLocation location, OnDebuggerBreakpointOperationComplete on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }
    view->remove_debugger_breakpoint(move(location), move(on_complete));
}

void Application::retrieve_debugger_source_positions(u64 view_id, Web::HTML::ScriptRegistryIdentifier source_id, OnDebuggerSourcePositionsReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }
    view->retrieve_debugger_source_positions(source_id, move(on_complete));
}

void Application::complete_console_input(u64 view_id, String const& input, OnConsoleInputCompleted on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(DevTools::DevToolsDelegate::ConsoleInputCompletion {});
        return;
    }

    view->complete_js_console_input(input, move(on_complete));
}

void Application::resolve_dom_node_url(u64 view_id, Optional<Web::UniqueNodeID> node_id, String const& url, OnResolvedURLReceived on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(url);
        return;
    }

    view->resolve_dom_node_url(node_id, url, move(on_complete));
}

void Application::evaluate_javascript(u64 view_id, String const& script, OnScriptEvaluationComplete on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->js_console_input(script, move(on_complete));
}

void Application::evaluate_console_input(u64 view_id, String const& source, OnConsoleInputEvaluated on_complete) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value()) {
        on_complete(Error::from_string_literal("Unable to locate tab"));
        return;
    }

    view->evaluate_console_input(source, move(on_complete));
}

void Application::listen_for_console_messages(u64 view_id, OnConsoleMessage on_console_message) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_console_message = move(on_console_message);
}

void Application::stop_listening_for_console_messages(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_console_message = nullptr;
}

void Application::start_sending_console_output(u64 view_id, bool messages, bool errors) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->start_sending_console_output(messages, errors);
}

void Application::listen_for_network_events(u64 view_id, OnNetworkRequestStarted on_request_started, OnNetworkResponseHeadersReceived on_response_headers, OnNetworkResponseBodyReceived on_response_body, OnNetworkRequestFinished on_request_finished) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_network_request_started = [on_request_started = move(on_request_started)](u64 request_id, URL::URL const& url, ByteString const& method, Vector<HTTP::Header> const& headers, ByteBuffer request_body, Optional<String> initiator_type, String referrer_policy, bool is_navigation_request, Web::Fetch::Infrastructure::RequestPriority priority) {
        on_request_started({
            .request_id = request_id,
            .url = url.to_string(),
            .method = TextCodec::isomorphic_decode(method),
            .start_time = UnixDateTime::now(),
            .request_headers = headers,
            .request_body = move(request_body),
            .initiator_type = move(initiator_type),
            .referrer_policy = move(referrer_policy),
            .is_navigation_request = is_navigation_request,
            .priority = priority,
        });
    };

    view->on_network_response_headers_received = [on_response_headers = move(on_response_headers)](u64 request_id, u32 status_code, Optional<String> const& reason_phrase, Vector<HTTP::Header> const& headers, Requests::CacheState cache_state) {
        on_response_headers({ request_id, status_code, reason_phrase, headers, cache_state });
    };

    view->on_network_response_body_received = [on_response_body = move(on_response_body)](u64 request_id, ByteBuffer data) {
        on_response_body(request_id, move(data));
    };

    view->on_network_request_finished = [on_request_finished = move(on_request_finished)](u64 request_id, u64 body_size, Requests::RequestTimingInfo const& timing_info, Optional<Requests::NetworkError> const& network_error) {
        on_request_finished({ request_id, body_size, timing_info, network_error });
    };
}

void Application::stop_listening_for_network_events(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->on_network_request_started = nullptr;
    view->on_network_response_headers_received = nullptr;
    view->on_network_response_body_received = nullptr;
    view->on_network_request_finished = nullptr;
}

void Application::listen_for_navigation_events(u64 view_id, OnNavigationStarted on_started, OnNavigationFinished on_finished) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;
    stop_listening_for_navigation_events(view_id);

    ViewImplementation::NavigationListener listener;
    listener.on_load_start = [on_started = move(on_started)](URL::URL const& url) {
        on_started(url.to_string());
    };
    listener.on_load_finish = [view_id = view->view_id(), on_finished = move(on_finished)](URL::URL const& url) {
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value())
            return;
        on_finished(url.to_string(), view->title().to_well_formed_utf8());
    };

    auto listener_id = view->add_navigation_listener(move(listener));
    m_navigation_listener_ids.set(view_id, listener_id);
}

void Application::stop_listening_for_navigation_events(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    if (auto listener_id = m_navigation_listener_ids.get(view_id); listener_id.has_value()) {
        view->remove_navigation_listener(listener_id.value());
        m_navigation_listener_ids.remove(view_id);
    }
}

void Application::listen_for_inspect_element_requests(u64 view_id, OnInspectElementRequest on_inspect_element_request) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->listen_for_inspect_element_requests(move(on_inspect_element_request));
}

void Application::stop_listening_for_inspect_element_requests(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->stop_listening_for_inspect_element_requests();
}

void Application::did_connect_devtools_client(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->did_connect_devtools_client();
}

void Application::did_disconnect_devtools_client(u64 view_id) const
{
    auto view = ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return;

    view->did_disconnect_devtools_client();
}

void Application::did_close_devtools_connection()
{
    m_devtools_client.clear();
}

}
