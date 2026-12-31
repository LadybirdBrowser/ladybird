/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/SystemDescription.h>

static constexpr Array environment_variables { "XDG_CURRENT_DESKTOP"sv, "XDG_SESSION_TYPE"sv, "container"sv, "DISPLAY"sv, "WAYLAND_DISPLAY"sv };

// Puts back what a test changes of the environment, the resource root and the UI toolkit.
struct RestoreSystem {
    RestoreSystem()
    {
        for (auto name : environment_variables)
            saved.append(Core::Environment::get(name).map([](auto value) { return ByteString { value }; }));
    }

    ~RestoreSystem()
    {
        for (size_t i = 0; i < environment_variables.size(); ++i) {
            if (saved[i].has_value())
                MUST(Core::Environment::set(environment_variables[i], *saved[i], Core::Environment::Overwrite::Yes));
            else
                MUST(Core::Environment::unset(environment_variables[i]));
        }
        WebView::s_ladybird_resource_root = resource_root;
        WebView::set_ui_toolkit_for_reports({}, {}, {});
    }

    Vector<Optional<ByteString>> saved;
    ByteString resource_root { WebView::s_ladybird_resource_root };
};

static Optional<String> reported_value(StringView name)
{
    auto lines = WebView::describe_system_for_report();
    for (auto line : lines.bytes_as_string_view().split_view('\n')) {
        if (line.starts_with(name) && line.substring_view(name.length()).starts_with(": "sv))
            return MUST(String::from_utf8(line.substring_view(name.length() + 2)));
    }
    return {};
}

TEST_CASE(a_report_names_the_desktop_session_and_ui_toolkit)
{
    RestoreSystem restore;
    MUST(Core::Environment::set("XDG_CURRENT_DESKTOP"sv, "ubuntu:GNOME"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("XDG_SESSION_TYPE"sv, "wayland"sv, Core::Environment::Overwrite::Yes));
    WebView::set_ui_toolkit_for_reports("Qt"_string, "6.10.1"_string, "wayland"_string);

    EXPECT_EQ(reported_value("Desktop"sv), "ubuntu:GNOME"sv);
    EXPECT_EQ(reported_value("Session type"sv), "wayland"sv);
    EXPECT_EQ(reported_value("UI toolkit"sv), "Qt 6.10.1"sv);
    EXPECT_EQ(reported_value("UI platform"sv), "wayland"sv);
    EXPECT(reported_value("Install method"sv).has_value());
    EXPECT(reported_value("Logical CPUs"sv).has_value());
    auto memory = reported_value("Memory"sv);
    EXPECT(memory.has_value() && memory->bytes_as_string_view().ends_with(" GiB"sv));
#if defined(AK_OS_MACOS)
    EXPECT(reported_value("OS version"sv).has_value());
    EXPECT(reported_value("Virtual machine"sv).has_value());

    // Containers that leave no file of their own behind name themselves in the environment.
    MUST(Core::Environment::set("container"sv, "systemd-nspawn"sv, Core::Environment::Overwrite::Yes));
    EXPECT_EQ(reported_value("Container"sv), "systemd-nspawn"sv);
#endif
}

#if defined(AK_OS_WINDOWS)
TEST_CASE(windows_reports_its_build_and_revision)
{
    auto os_version = reported_value("OS version"sv);
    auto kernel_release = reported_value("Kernel release"sv);
    VERIFY(os_version.has_value() && kernel_release.has_value());
    EXPECT_EQ(os_version->bytes_as_string_view().count("."sv), 2uz);
    EXPECT_EQ(kernel_release->bytes_as_string_view().count("."sv), 3uz);
    EXPECT(kernel_release->starts_with_bytes(MUST(String::formatted("{}.", os_version.value()))));
}
#endif

TEST_CASE(only_a_package_reports_its_target)
{
    RestoreSystem restore;
    Test::TemporaryDirectory directory { "TestSystemDescription"sv };
    auto write = [&](StringView name, StringView contents) {
        auto file = MUST(Core::File::open(directory.path().append(name).string(), Core::File::OpenMode::Write));
        MUST(file->write_until_depleted(contents.bytes()));
    };
    WebView::s_ladybird_resource_root = directory.path().string();

    write("package-target"sv, "ID=ubuntu\nVERSION_ID=\"24.04\"\n"sv);
    EXPECT(!reported_value("Package target"sv).has_value());

    write("package-format"sv, "DEB\n"sv);
#if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    EXPECT(!reported_value("Package target"sv).has_value());
#else
    EXPECT_EQ(reported_value("Install method"sv), "deb"sv);
    EXPECT_EQ(reported_value("Package target"sv), "ubuntu 24.04"sv);
#endif
}

TEST_CASE(a_report_names_a_c_library_it_can_identify)
{
    auto c_library = reported_value("C library"sv);
#if defined(__GLIBC__)
    VERIFY(c_library.has_value());
    auto value = c_library->bytes_as_string_view();
    VERIFY(value.starts_with("glibc "sv));
    auto version = value.substring_view("glibc "sv.length());
    EXPECT(!version.is_empty() && all_of(version, [](char c) { return is_ascii_digit(c) || c == '.'; }));
#elif defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    EXPECT(!c_library.has_value());
#endif
}

TEST_CASE(a_report_carries_nothing_personal_from_the_environment)
{
    RestoreSystem restore;
    MUST(Core::Environment::unset("DISPLAY"sv));
    MUST(Core::Environment::unset("WAYLAND_DISPLAY"sv));
    MUST(Core::Environment::set("XDG_CURRENT_DESKTOP"sv, "/home/someone/.local/desktop"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("XDG_SESSION_TYPE"sv, ByteString::repeated('x', 65), Core::Environment::Overwrite::Yes));
    WebView::set_ui_toolkit_for_reports("Qt\nSomeone"_string, "6.10.1"_string, {});

    EXPECT_EQ(reported_value("Desktop"sv), "other"sv);
    EXPECT(!reported_value("Session type"sv).has_value());
    EXPECT(!reported_value("UI toolkit"sv).has_value());
    EXPECT(!reported_value("UI platform"sv).has_value());

    WebView::set_ui_toolkit_for_reports("Qt"_string, "6.10.1-someone"_string, {});
    EXPECT_EQ(reported_value("UI toolkit"sv), "Qt"sv);
}

TEST_CASE(a_report_trims_its_values)
{
    RestoreSystem restore;
    WebView::set_ui_toolkit_for_reports("  Qt"_string, "6.10.1"_string, "   "_string);

    EXPECT_EQ(reported_value("UI toolkit"sv), "Qt 6.10.1"sv);
    EXPECT(!reported_value("UI platform"sv).has_value());
}
