/*
 * Copyright (c) 2024-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Application.h"
#include "Fixture.h"

#include <AK/LexicalPath.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Database.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGamepad/SDLGamepadSource.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/NotificationManager.h>
#include <LibWebView/RecordingNotificationBackend.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/TestSpellChecker.h>
#include <LibWebView/TestTranslator.h>
#include <LibWebView/WebContentPage.h>
#include <errno.h>
#include <stdlib.h>

namespace TestWeb {

Application::Application(Optional<ByteString> ladybird_binary_path)
    : WebView::Application(move(ladybird_binary_path))
    , test_concurrency(Core::System::hardware_concurrency())
    , python_executable_path(LADYBIRD_PYTHON_EXECUTABLE)
{
    if (auto ladybird_source_dir = Core::Environment::get("LADYBIRD_SOURCE_DIR"sv); ladybird_source_dir.has_value())
        test_root_path = LexicalPath::join(*ladybird_source_dir, "Tests"sv, "LibWeb"sv).string();

    if (Core::Environment::has("CLAUDECODE"sv) || Core::Environment::has("CODEX_SANDBOX"sv))
        quiet = true;

    set_spell_checker(make<WebView::TestSpellChecker>());
    set_translator(make<WebView::TestTranslator>());
    WebView::GamepadManager::the().set_source(make<Gamepad::SDLGamepadSource>(Gamepad::IgnoreSystemGamepads::Yes));
}

Application::~Application()
{
    for (auto& fixture : Fixture::all())
        fixture->teardown();
}

void Application::create_platform_arguments(Core::ArgsParser& args_parser)
{
    args_parser.add_option(test_root_path, "Path containing the tests to run", "test-path", 0, "path");
    args_parser.add_option(results_directory, "Directory to store test results", "results-dir", 'R', "path");
    args_parser.add_option(write_fuzzy_stats, "Write statistics for differing screenshots to fuzzy-stats.json", "write-fuzzy-stats");
    args_parser.add_option(test_concurrency, "Maximum number of tests to run at once", "test-concurrency", 'j', "jobs");
    args_parser.add_option(test_globs, "Only run tests matching the given glob", "filter", 'f', "glob");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "Require a painter for the run",
        .long_name = "painter",
        .value_name = "default|software|metal|gpu|reference|any",
        .accept_value = [&](StringView value) {
            if (value == "default"sv)
                painter_requirement = PainterRequirement::Default;
            else if (value == "software"sv)
                painter_requirement = PainterRequirement::Software;
            else if (value == "metal"sv)
                painter_requirement = PainterRequirement::Metal;
            else if (value == "gpu"sv)
                painter_requirement = PainterRequirement::GPU;
            else if (value == "reference"sv)
                painter_requirement = PainterRequirement::Reference;
            else if (value == "any"sv)
                painter_requirement = PainterRequirement::Any;
            else
                return false;
            return true;
        },
    });
    args_parser.add_option(python_executable_path, "Path to python3", "python-executable", 'P', "path");
    args_parser.add_option(dump_gc_graph, "Dump GC graph", "dump-gc-graph", 'G');
    args_parser.add_option(fail_fast, "Abort on first failure/timeout/crash (offers debugger attach on timeout)", "fail-fast");

    args_parser.add_option(repeat_count, "Repeat all matched tests N times", "repeat", 0, "n");

    args_parser.add_option(test_dry_run, "List the tests that would be run, without running them", "dry-run");
    args_parser.add_option(rebaseline, "Rebaseline any executed layout or text tests", "rebaseline");
    args_parser.add_option(shuffle, "Shuffle the order of tests before running them", "shuffle", 's');
    args_parser.add_option(run_ui_process_session_history_tests, "Run tests that require UI-process session history seeding",
        "run-ui-process-session-history-tests");
    args_parser.add_option(verify_style, "Enable all style engine verification modes", "verify-style");
    args_parser.add_option(per_test_timeout_in_seconds, "Per-test timeout (default: 30)", "per-test-timeout", 't', "seconds");

    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Optional,
        .help_string = "Log extra information about test results (use multiple times for more information)",
        .long_name = "verbose",
        .short_name = 'v',
        .accept_value = [&](StringView value) -> ErrorOr<bool> {
            if (value.is_empty() && verbosity < NumericLimits<u8>::max()) {
                ++verbosity;
                return true;
            }

            return false;
        },
    });
}

void Application::create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options)
{
    if (painter_requirement == PainterRequirement::GPU) {
        if (browser_options.wgpu_adapter == WebView::WgpuAdapter::Software) {
            warnln("test-web: --painter=gpu cannot be combined with --wgpu-software-adapter");
            exit(1);
        }
        browser_options.wgpu_adapter = WebView::WgpuAdapter::Hardware;
    } else if (painter_requirement == PainterRequirement::Software) {
        if (browser_options.wgpu_adapter == WebView::WgpuAdapter::Hardware) {
            warnln("test-web: --painter=software cannot be combined with --wgpu-hardware-adapter");
            exit(1);
        }
        browser_options.wgpu_adapter = WebView::WgpuAdapter::Software;
    }

    if (verify_style) {
        // NB: The style engine checks what it installed against a cold computation of the document.
        MUST(Core::Environment::set("LIBWEB_STYLE_SELFCHECK"sv, "1"sv, Core::Environment::Overwrite::Yes));
        // NB: The style engine compares each group an element takes with the one its values build.
        MUST(Core::Environment::set("LIBWEB_VERIFY_STYLE_CHUNKS"sv, "1"sv, Core::Environment::Overwrite::Yes));
        // NB: A cold computation per update takes a large document's test past the usual timeout.
        per_test_timeout_in_seconds = max(per_test_timeout_in_seconds, 180);
    }
    browser_options.headless_mode = WebView::HeadlessMode::Test;
    browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;

    request_server_options.http_disk_cache_mode = WebView::HTTPDiskCacheMode::Testing;

    // Every test is served from a site of its own, so a site's RequestServer is never used again once its test is done.
    request_server_options.idle_site_request_server_timeout = AK::Duration::zero();

    // Trust the AIA integration test's root CA (written by the http-test-server fixture) — so its broken-chain HTTPS
    // hosts validate once their intermediate is fetched. Must match the path passed in HttpEchoServerFixture::setup.
    // Create the file before sandbox startup; the fixture must overwrite the same inode.
    auto aia_test_ca_path = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("ladybird-aia-test-ca-{}.pem", Core::System::getpid())).string();
    if (auto file = Core::File::open(aia_test_ca_path, Core::File::OpenMode::Write); file.is_error())
        warnln("Unable to create {}: {}", aia_test_ca_path, file.error());
    request_server_options.certificates.append(move(aia_test_ca_path));

    web_content_options.is_test_mode = WebView::IsTestMode::Yes;

    // Allow window.open() to succeed for tests.
    browser_options.allow_popups = WebView::AllowPopups::Yes;

    // Ensure consistent font rendering between operating systems.
    web_content_options.force_fontconfig = WebView::ForceFontconfig::Yes;
    // NB: WPT's Ahem stylesheet prefers local('Ahem'). Make the test font available before
    //     navigation so its metrics do not depend on an asynchronous font download.
    auto font_directory = LexicalPath::join(test_root_path, "Ref/input/wpt-import/fonts"sv).string();
    browser_options.additional_font_directories.append(MUST(String::from_byte_string(LexicalPath::absolute_path(MUST(Core::System::getcwd()), font_directory))));

    // Ensure tests are resilient to minor changes to the viewport scrollbar.
    web_content_options.paint_viewport_scrollbars = WebView::PaintViewportScrollbars::No;

    // Ensure consistent time zone operations across different machine configurations.
    web_content_options.default_time_zone = "UTC"sv;

    if (dump_gc_graph) {
        // Force all tests to run in serial if we are interested in the GC graph.
        test_concurrency = 1;
    }
}

ErrorOr<LexicalPath> Application::default_path_for_downloaded_file(ByteString const& file) const
{
    if (!downloads_directory.has_value())
        return Error::from_errno(ECANCELED);
    return LexicalPath::join(*downloads_directory, Web::sanitize_suggested_download_filename(file));
}

NonnullOwnPtr<WebView::NotificationBackend> Application::create_notification_backend()
{
    return make<WebView::RecordingNotificationBackend>();
}

void Application::focus_page_from_notification(WebView::WebContentPage& page)
{
    if (auto* recording_backend = WebView::NotificationManager::the().backend().as_recording_backend())
        recording_backend->record_focus(page.id());
}

void Application::open_url_in_new_tab_from_notification(URL::URL const& url, Web::PageId originating_page, WebView::CanonicalTraversable*, WebView::IsPrivate)
{
    if (auto* recording_backend = WebView::NotificationManager::the().backend().as_recording_backend())
        recording_backend->record_open(url, originating_page);
}

ErrorOr<void> Application::create_service_worker_store()
{
    auto database = TRY(Database::Database::create_memory_backed());
    if (TRY(WebView::ServiceWorkerStore::migrate_schema(*database)) != Database::MigrationOutcome::Success)
        return Error::from_string_literal("Unable to create the tables of the service worker store");
    default_session().service_worker_store = TRY(WebView::ServiceWorkerStore::create(*database));
    default_session().service_worker_cache_store = TRY(WebView::ServiceWorkerCacheStore::create(*database));
    default_session().service_worker_registry->load_stored_caches();
    return {};
}

ErrorOr<void> Application::load_test_extensions()
{
    struct TestExtension {
        StringView path;
        StringView id;
        StringView uuid;
    };
    static constexpr Array test_extensions {
        TestExtension { "basic"sv, "basic@extensions.tests.ladybird.org"sv, "c0ffee00-0000-4000-8000-000000000001"sv },
        TestExtension { "packed.xpi"sv, "packed@extensions.tests.ladybird.org"sv, "c0ffee00-0000-4000-8000-000000000002"sv },
        TestExtension { "outside-popup"sv, "outside-popup@extensions.tests.ladybird.org"sv, "c0ffee00-0000-4000-8000-000000000003"sv },
        TestExtension { "manifest-v3"sv, "manifest-v3@extensions.tests.ladybird.org"sv, "c0ffee00-0000-4000-8000-000000000004"sv },
    };

    for (auto const& test_extension : test_extensions) {
        // NB: A test root without the extension, such as one that only lists its tests or that has tests of its own,
        //     runs without it. The tests that need it then fail on their own.
        auto path = LexicalPath::join(test_root_path, "Extensions"sv, test_extension.path).string();
        if (!FileSystem::exists(path))
            continue;
        if (auto result = extension_registry().pin_uuid_for_testing(test_extension.id, test_extension.uuid); result.is_error()) {
            warnln("Unable to pin the UUID of the test extension {}: {}", test_extension.id, result.error());
            return Error::from_string_literal("Unable to pin the UUID of a test extension");
        }
        auto extension = load_extension(path);
        if (extension.is_error()) {
            warnln("Unable to load the test extension in {}: {}", path, extension.error());
            return Error::from_string_literal("Unable to load a test extension");
        }
        m_test_extensions.append(extension.release_value());
    }

    return {};
}

Optional<ByteString> Application::test_extension_directory(StringView name) const
{
    // NB: A test names the extension, so only a plain name is taken, which names a directory in Extensions.
    if (name.is_empty() || !all_of(name, [](char c) { return is_ascii_lower_alpha(c) || is_ascii_digit(c) || c == '-'; }))
        return {};
    auto path = LexicalPath::join(test_root_path, "Extensions"sv, name).string();
    if (!FileSystem::is_directory(path))
        return {};
    return path;
}

ErrorOr<void> Application::wait_for_test_extensions(Function<bool()> const& should_stop)
{
    // NB: The tests start once the background pages of the test extensions have loaded and added their listeners, so
    //     that no test sends them a message before they can answer it. Nothing else bounds this wait, so it gets the
    //     per-test timeout.
    auto background_pages_loaded = [&] {
        return all_of(m_test_extensions, [](auto const& extension) {
            auto const* background_page = extension->background_page();
            return !background_page || background_page->has_finished_loading();
        });
    };
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(per_test_timeout_in_seconds), [&] {
        timed_out = true;
    });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return background_pages_loaded() || timed_out || should_stop(); });
    timer->stop();
    if (!background_pages_loaded() && !should_stop())
        return Error::from_string_literal("Timed out waiting for the background pages of the test extensions to load");
    return {};
}

ErrorOr<void> Application::launch_test_fixtures()
{
    Fixture::initialize_fixtures();

    // FIXME: Add option to only run specific fixtures from command line by name
    //        And an option to not run any fixtures at all
    for (auto const& fixture : Fixture::all()) {
        if (auto result = fixture->setup(web_content_options()); result.is_error())
            return result;
    }

    return {};
}

}
