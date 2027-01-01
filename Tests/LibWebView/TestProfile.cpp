/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/Directory.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibDatabase/Database.h>
#include <LibFileSystem/FileSystem.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/HeaderList.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/BrowserProcess.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/Profile.h>
#include <LibWebView/Settings.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/Utilities.h>

#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
#    include <sys/resource.h>
#    include <sys/stat.h>
#    include <unistd.h>
#endif

static ByteString test_root()
{
    return LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("test-profile-{}", Core::System::getpid())).string();
}

static WebView::ProfileRoots roots()
{
    auto root = test_root();
    return {
        .config = LexicalPath::join(root, "config-root"sv).string(),
        .data = LexicalPath::join(root, "data-root"sv).string(),
        .cache = LexicalPath::join(root, "cache-root"sv).string(),
        .runtime = LexicalPath::join(root, "runtime-root"sv).string(),
        .temporary = LexicalPath::join(root, "temporary-root"sv).string(),
    };
}

static void remove_test_root()
{
    if (FileSystem::exists(test_root()))
        MUST(FileSystem::remove(test_root(), FileSystem::RecursionMode::Allowed));
}

static URL::URL parse_url(StringView url)
{
    return URL::Parser::basic_parse(url).release_value();
}

TEST_CASE(profile_names)
{
    EXPECT(WebView::Profile::is_valid_name("default"sv));
    EXPECT(WebView::Profile::is_valid_name("release-2_0"sv));
    EXPECT(WebView::Profile::is_valid_name("legacy"sv));
    EXPECT(!WebView::Profile::is_valid_name({}));
    EXPECT(!WebView::Profile::is_valid_name("Default"sv));
    EXPECT(!WebView::Profile::is_valid_name("has.dot"sv));
    EXPECT(!WebView::Profile::is_valid_name("has/slash"sv));
}

TEST_CASE(routing_identity)
{
    EXPECT_EQ(WebView::Profile::routing_identifier("/profiles/default"sv), WebView::Profile::routing_identifier("/profiles/default"sv));
    EXPECT_NE(WebView::Profile::routing_identifier("/profiles/default"sv), WebView::Profile::routing_identifier("/profiles/work"sv));
    EXPECT_EQ(WebView::Profile::routing_identifier("/profiles/default"sv).length(), 32u);
}

#if !defined(AK_OS_MACOS)
static constexpr auto pid_file_name = "Ladybird.pid"sv;
static constexpr auto socket_file_name = "Ladybird.socket"sv;

static void write_file(LexicalPath const& path, StringView contents)
{
    auto file = MUST(Core::File::open(path.string(), Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(contents));
}

static ByteString read_file(LexicalPath const& path)
{
    auto file = MUST(Core::File::open(path.string(), Core::File::OpenMode::Read));
    return ByteString::copy(MUST(file->read_until_eof()));
}

static void expect_browser_starts(WebView::BrowserProcess& browser_process, LexicalPath const& runtime)
{
    auto disposition = TRY_OR_FAIL(browser_process.connect({}, WebView::NewWindow::No, runtime.string(), "test-profile"sv, {}, {}));
    EXPECT_EQ(disposition, WebView::BrowserProcess::ProcessDisposition::ContinueMainProcess);
}

TEST_CASE(startup_recovers_when_stale_pid_matches_current_process)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    // An earlier browser in another PID namespace can leave behind a PID file that matches ours.
    write_file(runtime.path().append(pid_file_name), ByteString::number(Core::System::getpid()));

    Core::EventLoop loop;
    WebView::BrowserProcess browser_process;
    expect_browser_starts(browser_process, runtime.path());
}

#    if defined(AK_OS_WINDOWS)
static ErrorOr<Core::Process> spawn_program_that_is_not_a_browser()
{
    return Core::Process::spawn("C:\\Windows\\System32\\PING.EXE"sv, Array { "-n"sv, "60"sv, "127.0.0.1"sv });
}

TEST_CASE(startup_recovers_when_the_pid_of_a_browser_that_is_gone_was_reused)
{
    auto other_program = TRY_OR_FAIL(spawn_program_that_is_not_a_browser());
    ScopeGuard end_other_program = [&] { MUST(other_program.terminate(Core::Process::TerminationMode::Forceful)); };
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto pid_path = runtime.path().append(pid_file_name);
    write_file(pid_path, ByteString::number(other_program.pid()));
    TRY_OR_FAIL(FileSystem::set_modification_time(pid_path.string(), UnixDateTime::now() - AK::Duration::from_seconds(60)));

    Core::EventLoop loop;
    WebView::BrowserProcess browser_process;
    expect_browser_starts(browser_process, runtime.path());
}

// An installation at another path can run as the browser of the same profile.
TEST_CASE(startup_leaves_the_profile_to_a_browser_with_another_executable)
{
    auto other_program = TRY_OR_FAIL(spawn_program_that_is_not_a_browser());
    ScopeGuard end_other_program = [&] { MUST(other_program.terminate(Core::Process::TerminationMode::Forceful)); };
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto pid_path = runtime.path().append(pid_file_name);
    write_file(pid_path, ByteString::number(other_program.pid()));

    Core::EventLoop loop;
    WebView::BrowserProcess browser_process;
    EXPECT(browser_process.connect({}, WebView::NewWindow::No, runtime.path().string(), "test-profile"sv, {}, {}).is_error());
    EXPECT(FileSystem::exists(pid_path.string()));
}

TEST_CASE(browser_starts_and_quits_without_unix_sockets)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    Core::EventLoop loop;
    {
        WebView::BrowserProcess browser_process;
        browser_process.do_without_unix_sockets_for_testing();
        expect_browser_starts(browser_process, runtime.path());
        EXPECT_EQ(read_file(runtime.path().append(pid_file_name)), ByteString::number(Core::System::getpid()));
        EXPECT(!FileSystem::exists(runtime.path().append(socket_file_name).string()));
    }
    EXPECT(!FileSystem::exists(runtime.path().append(pid_file_name).string()));
}

TEST_CASE(startup_without_unix_sockets_looks_at_the_process_in_the_pid_file)
{
    auto other_program = TRY_OR_FAIL(spawn_program_that_is_not_a_browser());
    ScopeGuard end_other_program = [&] { MUST(other_program.terminate(Core::Process::TerminationMode::Forceful)); };
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto pid_path = runtime.path().append(pid_file_name);
    write_file(pid_path, ByteString::number(other_program.pid()));

    Core::EventLoop loop;
    WebView::BrowserProcess browser_process;
    browser_process.do_without_unix_sockets_for_testing();
    EXPECT(browser_process.connect({}, WebView::NewWindow::No, runtime.path().string(), "test-profile"sv, {}, {}).is_error());
    EXPECT_EQ(read_file(pid_path), ByteString::number(other_program.pid()));

    TRY_OR_FAIL(FileSystem::set_modification_time(pid_path.string(), UnixDateTime::now() - AK::Duration::from_seconds(60)));
    expect_browser_starts(browser_process, runtime.path());
}
#    endif

TEST_CASE(quitting_removes_the_files_of_the_browser)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    Core::EventLoop loop;
    {
        WebView::BrowserProcess browser_process;
        expect_browser_starts(browser_process, runtime.path());
        EXPECT_EQ(read_file(runtime.path().append(pid_file_name)), ByteString::number(Core::System::getpid()));
        EXPECT(FileSystem::exists(runtime.path().append(socket_file_name).string()));
    }
    EXPECT(!FileSystem::exists(runtime.path().append(pid_file_name).string()));
    EXPECT(!FileSystem::exists(runtime.path().append(socket_file_name).string()));
}

TEST_CASE(quitting_without_a_socket_file)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    Core::EventLoop loop;
    {
        WebView::BrowserProcess browser_process;
        expect_browser_starts(browser_process, runtime.path());
        TRY_OR_FAIL(FileSystem::remove(runtime.path().append(socket_file_name).string(), FileSystem::RecursionMode::Disallowed));
    }
    EXPECT(!FileSystem::exists(runtime.path().append(pid_file_name).string()));
}

TEST_CASE(quitting_leaves_the_files_of_another_browser)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto pid_path = runtime.path().append(pid_file_name);
    auto socket_path = runtime.path().append(socket_file_name);
    auto other_browser_pid = ByteString::number(Core::System::getpid() + 1);

    Core::EventLoop loop;
    {
        WebView::BrowserProcess browser_process;
        expect_browser_starts(browser_process, runtime.path());
        for (auto const& path : { pid_path, socket_path })
            TRY_OR_FAIL(FileSystem::remove(path.string(), FileSystem::RecursionMode::Disallowed));
        write_file(pid_path, other_browser_pid);
        write_file(socket_path, "other"sv);
    }
    EXPECT_EQ(read_file(pid_path), other_browser_pid);
    EXPECT_EQ(read_file(socket_path), "other"sv);
}

TEST_CASE(quitting_during_another_launch_leaves_every_file)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    Core::EventLoop loop;
    {
        OwnPtr<Core::File> startup_lock;
        WebView::BrowserProcess browser_process;
        expect_browser_starts(browser_process, runtime.path());
        startup_lock = TRY_OR_FAIL(Core::File::open(runtime.path().append("startup.lock"sv).string(), Core::File::OpenMode::ReadWrite));
        EXPECT(TRY_OR_FAIL(startup_lock->try_lock_until_closed()));
    }
    EXPECT_EQ(read_file(runtime.path().append(pid_file_name)), ByteString::number(Core::System::getpid()));
    EXPECT(FileSystem::exists(runtime.path().append(socket_file_name).string()));

    WebView::BrowserProcess browser_process;
    expect_browser_starts(browser_process, runtime.path());
}

static constexpr auto closing_browser_runtime_variable = "TEST_PROFILE_CLOSING_BROWSER_RUNTIME"sv;

static bool wait_for_file_with_content(ByteString const& path)
{
    for (size_t i = 0; i < 3000; ++i) {
        if (auto size = FileSystem::size_from_stat(path); !size.is_error() && size.value() > 0)
            return true;
        MUST(Core::System::sleep_ms(10));
    }
    return false;
}

// Does nothing unless startup_waits_for_a_closing_browser starts it as the browser that is closing.
TEST_CASE(closing_browser_process)
{
    auto runtime = Core::Environment::get(closing_browser_runtime_variable);
    if (!runtime.has_value())
        return;

    Core::EventLoop loop;
    {
        WebView::BrowserProcess browser_process;
        TRY_OR_FAIL(browser_process.connect({}, WebView::NewWindow::No, *runtime, "test-profile"sv, {}, {}));
        EXPECT(wait_for_file_with_content(LexicalPath::join(*runtime, "other-browser-starts"sv).string()));
        // A browser that is closing still has the profile, but no longer answers.
        TRY_OR_FAIL(Core::System::sleep_ms(2000));
    }
    // It drops its connections a while before its process is gone.
    write_file(LexicalPath { *runtime }.append("closing-browser-let-go"sv), "1"sv);
    TRY_OR_FAIL(Core::System::sleep_ms(500));
    auto end_file = TRY_OR_FAIL(Core::File::open(LexicalPath::join(*runtime, "closing-browser-ends"sv).string(), Core::File::OpenMode::Write));
    end_file->close();
}

static ErrorOr<Core::Process> spawn_closing_browser(LexicalPath const& runtime)
{
    TRY(Core::Environment::set(closing_browser_runtime_variable, runtime.string(), Core::Environment::Overwrite::Yes));
    ScopeGuard unset_variable = [] { MUST(Core::Environment::unset(closing_browser_runtime_variable)); };
    return Core::Process::spawn(TRY(Core::System::current_executable_path()), Array { "--suite"sv, "TestProfile"sv, "closing_browser_process"sv });
}

TEST_CASE(startup_waits_for_a_closing_browser)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto runtime_path = runtime.path().string();
    auto closing_browser = TRY_OR_FAIL(spawn_closing_browser(runtime.path()));

    EXPECT(wait_for_file_with_content(runtime.path().append("Ladybird.pid"sv).string()));
    auto start_file = TRY_OR_FAIL(Core::File::open(runtime.path().append("other-browser-starts"sv).string(), Core::File::OpenMode::Write));
    TRY_OR_FAIL(start_file->write_until_depleted("1"sv));
    start_file->close();

    Core::EventLoop loop;
    WebView::BrowserProcess browser_process;
    auto disposition = TRY_OR_FAIL(browser_process.connect({}, WebView::NewWindow::No, runtime_path, "test-profile"sv, {}, {}));
    EXPECT_EQ(disposition, WebView::BrowserProcess::ProcessDisposition::ContinueMainProcess);
    EXPECT(FileSystem::exists(runtime.path().append("closing-browser-ends"sv).string()));
    EXPECT_EQ(TRY_OR_FAIL(closing_browser.wait_for_termination()), 0);
}

TEST_CASE(startup_waits_for_a_closing_browser_that_left_its_files)
{
    Test::TemporaryDirectory runtime { "TestProfile"sv };
    auto closing_browser = TRY_OR_FAIL(spawn_closing_browser(runtime.path()));
    EXPECT(wait_for_file_with_content(runtime.path().append(pid_file_name).string()));

    Core::EventLoop loop;
    {
        auto startup_lock = TRY_OR_FAIL(Core::File::open(runtime.path().append("startup.lock"sv).string(), Core::File::OpenMode::ReadWrite));
        while (!TRY_OR_FAIL(startup_lock->try_lock_until_closed()))
            TRY_OR_FAIL(Core::System::sleep_ms(10));
        write_file(runtime.path().append("other-browser-starts"sv), "1"sv);
        EXPECT(wait_for_file_with_content(runtime.path().append("closing-browser-let-go"sv).string()));
        EXPECT(FileSystem::exists(runtime.path().append(pid_file_name).string()));
    }

    WebView::BrowserProcess browser_process;
    expect_browser_starts(browser_process, runtime.path());
    EXPECT(FileSystem::exists(runtime.path().append("closing-browser-ends"sv).string()));
    EXPECT_EQ(TRY_OR_FAIL(closing_browser.wait_for_termination()), 0);
}
#endif

TEST_CASE(named_and_default_layouts)
{
    remove_test_root();
    auto profile_roots = roots();

    auto named = MUST(WebView::Profile::create({ .name = "work" }, profile_roots));
    EXPECT_EQ(named.identifier(), "work"sv);
    EXPECT_EQ(named.paths().config, LexicalPath::join(profile_roots.config, "Ladybird/Profiles/work"sv).string());
    EXPECT_EQ(named.paths().data, LexicalPath::join(profile_roots.data, "Ladybird/Profiles/work"sv).string());
    EXPECT_EQ(named.paths().cache, LexicalPath::join(profile_roots.cache, "Ladybird/Profiles/work"sv).string());
    EXPECT_EQ(named.paths().runtime, LexicalPath::join(profile_roots.runtime, "Ladybird/Profiles/work"sv).string());

    auto default_profile = MUST(WebView::Profile::create({}, profile_roots));
    auto default_profile_path = LexicalPath::join("Ladybird/Profiles"sv, WebView::DEFAULT_PROFILE_NAME).string();
    EXPECT_EQ(default_profile.identifier(), WebView::DEFAULT_PROFILE_NAME);
    EXPECT_EQ(default_profile.paths().config, LexicalPath::join(profile_roots.config, default_profile_path).string());
    EXPECT_EQ(default_profile.paths().data, LexicalPath::join(profile_roots.data, default_profile_path).string());
    EXPECT_EQ(default_profile.paths().cache, LexicalPath::join(profile_roots.cache, default_profile_path).string());
    EXPECT_EQ(default_profile.paths().runtime, LexicalPath::join(profile_roots.runtime, default_profile_path).string());

    auto explicit_default_profile = MUST(WebView::Profile::create({ .name = "default" }, profile_roots));
    auto explicit_developer_profile = MUST(WebView::Profile::create({ .name = "developer" }, profile_roots));
    EXPECT_EQ(explicit_default_profile.identifier(), "default"sv);
    EXPECT_EQ(explicit_developer_profile.identifier(), "developer"sv);
    EXPECT_NE(explicit_default_profile.paths().identity, explicit_developer_profile.paths().identity);
    auto explicitly_selected_default = MUST(WebView::Profile::create({ .name = WebView::DEFAULT_PROFILE_NAME }, profile_roots));
    EXPECT_EQ(default_profile.paths().identity, explicitly_selected_default.paths().identity);
    remove_test_root();
}

TEST_CASE(custom_layout)
{
    remove_test_root();
    auto root = LexicalPath::join(test_root(), "custom"sv).string();
    auto profile = MUST(WebView::Profile::create({ .path = root }, roots()));
    auto canonical_root = MUST(FileSystem::real_path(root));
    EXPECT_EQ(profile.paths().config, LexicalPath::join(canonical_root, "config"sv).string());
    EXPECT_EQ(profile.paths().data, LexicalPath::join(canonical_root, "data"sv).string());
    EXPECT_EQ(profile.paths().cache, LexicalPath::join(canonical_root, "cache"sv).string());
    EXPECT_EQ(profile.paths().runtime, LexicalPath::join(canonical_root, "runtime"sv).string());
    EXPECT_EQ(profile.paths().identity, canonical_root);
    remove_test_root();
}

TEST_CASE(legacy_layout)
{
    remove_test_root();
    auto profile_roots = roots();
    auto profile = MUST(WebView::Profile::create_legacy(profile_roots));
    EXPECT_EQ(profile.identifier(), "legacy"sv);
    EXPECT_EQ(profile.paths().config, LexicalPath::join(profile_roots.config, "Ladybird"sv).string());
    EXPECT_EQ(profile.paths().data, LexicalPath::join(profile_roots.data, "Ladybird"sv).string());
    EXPECT_EQ(profile.paths().cache, LexicalPath::join(profile_roots.cache, "Ladybird"sv).string());
    EXPECT_EQ(profile.paths().runtime, profile_roots.runtime);
    remove_test_root();
}

TEST_CASE(invalid_selection)
{
    remove_test_root();
    EXPECT(WebView::Profile::create({ .name = "UPPER" }, roots()).is_error());
    EXPECT(WebView::Profile::create({ .path = "relative/path" }, roots()).is_error());
    EXPECT(WebView::Profile::create({ .name = "one", .temporary = true }, roots()).is_error());
    EXPECT(WebView::Profile::create({ .name = "one", .path = "/absolute" }, roots()).is_error());
    remove_test_root();
}

TEST_CASE(temporary_profiles_are_unique_and_removed)
{
    remove_test_root();
    ByteString first_root;
    ByteString second_root;
    {
        auto first = MUST(WebView::Profile::create({ .temporary = true }, roots()));
        auto second = MUST(WebView::Profile::create({ .temporary = true }, roots()));
        first_root = first.paths().identity;
        second_root = second.paths().identity;
        EXPECT_NE(first_root, second_root);
        EXPECT(FileSystem::is_directory(first.paths().config));
        EXPECT(FileSystem::is_directory(second.paths().data));
    }
    EXPECT(!FileSystem::exists(first_root));
    EXPECT(!FileSystem::exists(second_root));
    remove_test_root();
}

TEST_CASE(profile_settings_are_isolated)
{
    remove_test_root();
    auto first_profile = MUST(WebView::Profile::create({ .name = "first" }, roots()));
    auto second_profile = MUST(WebView::Profile::create({ .name = "second" }, roots()));

    auto first_settings_path = LexicalPath::join(first_profile.paths().config, "Settings.json"sv).string();
    auto first_settings = WebView::Settings::create(first_settings_path);
    auto first_settings_background_networking_enabled = !first_settings.background_networking_enabled();
    first_settings.set_background_networking_enabled(first_settings_background_networking_enabled);

    auto second_settings_path = LexicalPath::join(second_profile.paths().config, "Settings.json"sv).string();
    auto second_settings = WebView::Settings::create(second_settings_path);
    EXPECT_NE(first_settings_background_networking_enabled, second_settings.background_networking_enabled());
    EXPECT_EQ(first_settings_background_networking_enabled, WebView::Settings::create(first_settings_path).background_networking_enabled());

    remove_test_root();
}

TEST_CASE(profile_json_replaces_the_file_after_writing)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    auto original = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
    TRY_OR_FAIL(WebView::write_json_file(path, 56));
    auto replacement = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
    EXPECT_EQ(ByteString::copy(TRY_OR_FAIL(original->read_until_eof())), "1234"sv);
    EXPECT_EQ(ByteString::copy(TRY_OR_FAIL(replacement->read_until_eof())), "56"sv);
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(profile_json_survives_a_partial_write)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    TRY_OR_FAIL(Core::System::chmod(path, 0640));
    static sig_atomic_t volatile temporary_fd;
    static sig_atomic_t volatile mode_during_write;
    mode_during_write = -1;
    {
        auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
        temporary_fd = file->fd();
    }
    {
        struct rlimit limit;
        VERIFY(getrlimit(RLIMIT_FSIZE, &limit) == 0);
        auto handler = signal(SIGXFSZ, [](int) {
            auto saved_errno = errno;
            struct stat metadata;
            if (fstat(temporary_fd, &metadata) == 0)
                mode_during_write = metadata.st_mode & 0777;
            errno = saved_errno;
        });
        VERIFY(handler != SIG_ERR);
        auto mask = umask(0);
        ScopeGuard restore = [&] {
            umask(mask);
            VERIFY(setrlimit(RLIMIT_FSIZE, &limit) == 0);
            VERIFY(signal(SIGXFSZ, handler) != SIG_ERR);
        };
        struct rlimit short_write { 2, limit.rlim_max };
        VERIFY(setrlimit(RLIMIT_FSIZE, &short_write) == 0);
        EXPECT(WebView::write_json_file(path, 5678).is_error());
    }
    EXPECT_EQ(static_cast<int>(mode_during_write), 0600);

    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
    EXPECT_EQ(ByteString::copy(TRY_OR_FAIL(file->read_until_eof())), "1234"sv);
    Core::DirIterator entries { profile.path().string(), Core::DirIterator::SkipParentAndBaseDir };
    EXPECT_EQ(entries.next_path(), "Settings.json"sv);
    EXPECT(!entries.has_next());
}

TEST_CASE(profile_json_preserves_group_and_permissions)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    auto group = TRY_OR_FAIL(Core::File::stat(path)).st_gid;
    auto count = getgroups(0, nullptr);
    VERIFY(count >= 0);
    Vector<gid_t> groups;
    groups.resize(count);
    VERIFY(getgroups(count, groups.data()) == count);
    for (auto candidate : groups) {
        if (candidate == getegid() || candidate == group)
            continue;
        TRY_OR_FAIL(Core::System::chown(path, -1, candidate));
        group = candidate;
        break;
    }
    TRY_OR_FAIL(Core::System::chmod(path, 0640));
    TRY_OR_FAIL(WebView::write_json_file(path, 56));
    auto metadata = TRY_OR_FAIL(Core::File::stat(path));
    EXPECT_EQ(metadata.st_gid, group);
    EXPECT_EQ(static_cast<int>(metadata.st_mode & 0777), 0640);
}

TEST_CASE(profile_json_follows_a_symlink_to_a_long_filename)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto target = profile.path().append(ByteString::repeated('a', 250)).string();
    TRY_OR_FAIL(Core::System::symlink(target, path));
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    EXPECT(FileSystem::is_link(path));
    auto file = TRY_OR_FAIL(Core::File::open(target, Core::File::OpenMode::Read));
    EXPECT_EQ(ByteString::copy(TRY_OR_FAIL(file->read_until_eof())), "1234"sv);
}

TEST_CASE(profile_json_creates_a_missing_symlink_target)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto link = profile.path().append("link.json"sv).string();
    auto target = profile.path().append("target.json"sv).string();
    TRY_OR_FAIL(Core::System::symlink(link, path));
    TRY_OR_FAIL(Core::System::symlink("target.json"sv, link));
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    EXPECT(FileSystem::is_link(path));
    EXPECT(FileSystem::is_link(link));
    auto file = TRY_OR_FAIL(Core::File::open(target, Core::File::OpenMode::Read));
    EXPECT_EQ(ByteString::copy(TRY_OR_FAIL(file->read_until_eof())), "1234"sv);
}

TEST_CASE(profile_json_applies_the_umask_only_to_new_files)
{
    Test::TemporaryDirectory profile { "TestProfile"sv };
    auto path = profile.path().append("Settings.json"sv).string();
    auto mask = umask(0077);
    ScopeGuard restore = [&] { umask(mask); };
    TRY_OR_FAIL(WebView::write_json_file(path, 1234));
    EXPECT_EQ(static_cast<int>(TRY_OR_FAIL(Core::File::stat(path)).st_mode & 0777), 0600);
    TRY_OR_FAIL(Core::System::chmod(path, 0664));
    TRY_OR_FAIL(WebView::write_json_file(path, 56));
    EXPECT_EQ(static_cast<int>(TRY_OR_FAIL(Core::File::stat(path)).st_mode & 0777), 0664);
}
#endif

TEST_CASE(profile_databases_are_isolated)
{
    remove_test_root();
    auto first_profile = MUST(WebView::Profile::create({ .name = "first" }, roots()));
    auto second_profile = MUST(WebView::Profile::create({ .name = "second" }, roots()));
    auto url = parse_url("https://profile-isolation.example/"sv);

    {
        auto database = TRY_OR_FAIL(Database::Database::create(first_profile.paths().data, "Ladybird"sv));
        EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::StorageJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

        auto cookie_jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        HTTP::Cookie::ParsedCookie cookie {
            .name = "profile"_string,
            .value = "first"_string,
            .expiry_time_from_expires_attribute = UnixDateTime::now() + AK::Duration::from_seconds(3600),
        };
        cookie_jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());

        auto hsts_store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        hsts_store->store_policy("profile-isolation.example"_string, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(3600), false });

        auto storage_jar = TRY_OR_FAIL(WebView::StorageJar::create(*database));
        storage_jar->set_item(WebView::StorageEndpointType::LocalStorage, "https://profile-isolation.example"_string, "profile"_utf16, "first"_utf16);
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(second_profile.paths().data, "Ladybird"sv));
        EXPECT_EQ(TRY_OR_FAIL(WebView::CookieJar::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::HSTSStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::StorageJar::migrate_schema(*database)), Database::MigrationOutcome::Success);

        auto cookie_jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT(cookie_jar->get_all_cookies().is_empty());
        auto hsts_store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        EXPECT(!hsts_store->is_known_hsts_host("profile-isolation.example"sv));
        auto storage_jar = TRY_OR_FAIL(WebView::StorageJar::create(*database));
        EXPECT(!storage_jar->get_item(WebView::StorageEndpointType::LocalStorage, "https://profile-isolation.example"_string, "profile"_utf16).has_value());
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(first_profile.paths().data, "Ladybird"sv));
        auto cookie_jar = TRY_OR_FAIL(WebView::CookieJar::create(*database));
        EXPECT_EQ(cookie_jar->get_all_cookies().size(), 1uz);
        auto hsts_store = TRY_OR_FAIL(WebView::HSTSStore::create(*database));
        EXPECT(hsts_store->is_known_hsts_host("profile-isolation.example"sv));
        auto storage_jar = TRY_OR_FAIL(WebView::StorageJar::create(*database));
        EXPECT_EQ(storage_jar->get_item(WebView::StorageEndpointType::LocalStorage, "https://profile-isolation.example"_string, "profile"_utf16), Optional<Utf16String> { "first"_utf16 });
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(first_profile.paths().data, "History"sv));
        EXPECT_EQ(TRY_OR_FAIL(WebView::FaviconStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        auto history_store = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
        history_store->record_visit(url, "First profile"_string, UnixDateTime::from_seconds_since_epoch(1));
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(second_profile.paths().data, "History"sv));
        EXPECT_EQ(TRY_OR_FAIL(WebView::FaviconStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        EXPECT_EQ(TRY_OR_FAIL(WebView::HistoryStore::migrate_schema(*database)), Database::MigrationOutcome::Success);
        auto history_store = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
        EXPECT(!history_store->entry_for_url(url).has_value());
    }

    {
        auto database = TRY_OR_FAIL(Database::Database::create(first_profile.paths().data, "History"sv));
        auto history_store = TRY_OR_FAIL(WebView::HistoryStore::create(*database));
        EXPECT(history_store->entry_for_url(url).has_value());
    }

    remove_test_root();
}
