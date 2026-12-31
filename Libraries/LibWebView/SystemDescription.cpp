/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Environment.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/SystemDescription.h>
#include <LibWebView/SystemDescriptionFFI.h>

#if defined(AK_OS_MACOS)
#    include <sys/sysctl.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <AK/Utf16View.h>
#    include <AK/Vector.h>
#    include <AK/Windows.h>
#else
#    include <sys/utsname.h>
#endif

namespace WebView {

static_assert(to_underlying(InstallMethod::AppBundle) == to_underlying(FFI::InstallMethod::AppBundle));
static_assert(to_underlying(InstallMethod::DEB) == to_underlying(FFI::InstallMethod::Deb));
static_assert(to_underlying(InstallMethod::Manual) == to_underlying(FFI::InstallMethod::Manual));
static_assert(to_underlying(InstallMethod::RPM) == to_underlying(FFI::InstallMethod::Rpm));
static_assert(to_underlying(InstallationScope::AllUsers) == to_underlying(FFI::InstallationScope::AllUsers));
static_assert(to_underlying(InstallationScope::CurrentUser) == to_underlying(FFI::InstallationScope::CurrentUser));

static NeverDestroyed<String> s_ui_toolkit;
static NeverDestroyed<String> s_ui_toolkit_version;
static NeverDestroyed<String> s_ui_platform;

#if defined(AK_OS_MACOS)
static ByteString system_string(char const* name)
{
    char value[64] {};
    size_t size = sizeof(value);
    if (sysctlbyname(name, value, &size, nullptr, 0) != 0)
        return {};
    return StringView { value, strnlen(value, sizeof(value)) };
}

static StringView current_virtual_machine()
{
    int present = 0;
    size_t size = sizeof(present);
    if (sysctlbyname("kern.hv_vmm_present", &present, &size, nullptr, 0) != 0)
        return {};
    if (!present)
        return "no"sv;
    return system_string("hw.model").starts_with("VirtualMac"sv) ? "Apple Virtualization"sv : "yes"sv;
}
#endif

#if defined(AK_OS_WINDOWS)
// GetVersionEx reports an older version of Windows to an application that does not declare in its manifest that it
// supports the newer one. RtlGetVersion always reports the version that runs.
Optional<String> current_windows_version()
{
    using RtlGetVersionFunction = NTSTATUS(WINAPI*)(PRTL_OSVERSIONINFOW);

    auto* ntdll = GetModuleHandleW(L"ntdll.dll");
    if (!ntdll)
        return {};
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wcast-function-type-mismatch"
    auto rtl_get_version = reinterpret_cast<RtlGetVersionFunction>(GetProcAddress(ntdll, "RtlGetVersion"));
#    pragma clang diagnostic pop
    if (!rtl_get_version)
        return {};

    RTL_OSVERSIONINFOW info {};
    info.dwOSVersionInfoSize = sizeof(info);
    if (rtl_get_version(&info) != STATUS_SUCCESS)
        return {};
    return MUST(String::formatted("{}.{}.{}", info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber));
}

// Windows Update raises the revision and leaves the rest of the version alone. Only the registry has it.
static Optional<u32> current_windows_revision()
{
    DWORD revision = 0;
    DWORD size = sizeof(revision);
    if (RegGetValueW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", L"UBR", RRF_RT_REG_DWORD, nullptr, &revision, &size) != ERROR_SUCCESS)
        return {};
    return revision;
}
#endif

static ByteString kernel_release()
{
#if !defined(AK_OS_WINDOWS)
    utsname system {};
    if (uname(&system) == 0)
        return StringView { system.release, strnlen(system.release, sizeof(system.release)) };
#else
    auto version = current_windows_version();
    auto revision = current_windows_revision();
    if (version.has_value() && revision.has_value())
        return ByteString::formatted("{}.{}", *version, *revision);
#endif
    return {};
}

#if defined(AK_OS_WINDOWS)
// The installer writes the directory of its installation to the registry. It has one entry for all users and one for
// the current user.
static Optional<LexicalPath> directory_installed_for(HKEY users)
{
    static constexpr auto record = L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{A8076A70-8E51-44D8-8A1C-20BA42933599}_is1";
    static constexpr auto directory_of_record = L"Inno Setup: App Path";

    DWORD size = 0;
    if (RegGetValueW(users, record, directory_of_record, RRF_RT_REG_SZ, nullptr, nullptr, &size) != ERROR_SUCCESS)
        return {};
    Vector<wchar_t> directory;
    directory.resize(size / sizeof(wchar_t));
    if (RegGetValueW(users, record, directory_of_record, RRF_RT_REG_SZ, nullptr, directory.data(), &size) != ERROR_SUCCESS)
        return {};

    auto utf8 = Utf16View { reinterpret_cast<char16_t const*>(directory.data()), wcslen(directory.data()) }.to_utf8();
    if (utf8.is_error())
        return {};
    return LexicalPath { utf8.value().to_byte_string() };
}
#endif

Optional<InstallationScope> scope_of_installation()
{
#if defined(AK_OS_WINDOWS)
    auto executable = Core::System::current_executable_path();
    if (executable.is_error())
        return {};
    auto directory = LexicalPath { executable.release_value() }.parent().parent();

    auto is_installed_for = [&](HKEY users) {
        auto installed = directory_installed_for(users);
        return installed.has_value() && installed->string().equals_ignoring_ascii_case(directory.string());
    };
    if (is_installed_for(HKEY_LOCAL_MACHINE))
        return InstallationScope::AllUsers;
    if (is_installed_for(HKEY_CURRENT_USER))
        return InstallationScope::CurrentUser;
#endif
    return {};
}

// The AppImage that this process runs from, if the user may put another file in its place.
Optional<ByteString> path_of_replaceable_appimage()
{
#if defined(AK_OS_LINUX)
    auto appimage = Core::Environment::get("APPIMAGE"sv);
    auto mount = Core::Environment::get("APPDIR"sv);
    auto executable = Core::System::current_executable_path();
    if (!appimage.has_value() || !mount.has_value() || executable.is_error())
        return {};

    // Every process that an AppImage starts inherits these variables, so they can be those of another application.
    auto real_mount = FileSystem::real_path(*mount);
    if (real_mount.is_error() || !LexicalPath { executable.release_value() }.is_child_of(LexicalPath { real_mount.release_value() }))
        return {};

    auto path = FileSystem::real_path(*appimage);
    if (path.is_error() || !FileSystem::is_regular_file(path.value()))
        return {};
    auto directory = LexicalPath::dirname(path.value());
    if (Core::System::access(directory, W_OK | X_OK).is_error())
        return {};

    // In a sticky directory such as /tmp, only the owner of a file or of the directory can replace the file.
    auto file_stat = Core::System::stat(path.value());
    auto directory_stat = Core::System::stat(directory);
    if (file_stat.is_error() || directory_stat.is_error())
        return {};
    auto is_owner = file_stat.value().st_uid == geteuid() || directory_stat.value().st_uid == geteuid();
    if ((directory_stat.value().st_mode & S_ISVTX) && !is_owner)
        return {};
    return path.release_value();
#else
    return {};
#endif
}

SystemDescriptionFacts::SystemDescriptionFacts()
    : m_kernel_release(kernel_release())
#if defined(AK_OS_MACOS)
    , m_macos_version(system_string("kern.osproductversion"))
#endif
#if defined(AK_OS_WINDOWS)
    , m_windows_version(current_windows_version().value_or({}))
#endif
    , m_installation_scope(scope_of_installation().map([](auto scope) { return static_cast<FFI::InstallationScope>(scope); }))
    , m_facts {
        .resource_root = ffi_bytes(s_ladybird_resource_root),
        .installation_scope = m_installation_scope.has_value() ? &m_installation_scope.value() : nullptr,
        .kernel_release = ffi_bytes(m_kernel_release),
        .macos_version = ffi_bytes(m_macos_version),
        .windows_version = ffi_bytes(m_windows_version),
#if defined(AK_OS_MACOS)
        .macos_virtual_machine = ffi_bytes(current_virtual_machine()),
#else
        .macos_virtual_machine = {},
#endif
        .logical_cpus = Core::System::hardware_concurrency(),
        .memory_bytes = Core::System::physical_memory_bytes(),
        .ui_toolkit = ffi_bytes(*s_ui_toolkit),
        .ui_toolkit_version = ffi_bytes(*s_ui_toolkit_version),
        .ui_platform = ffi_bytes(*s_ui_platform),
    }
{
}

bool is_installed_as_native_package()
{
    return FFI::webview_is_installed_as_native_package(ffi_bytes(s_ladybird_resource_root));
}

bool updates_from_repository(InstallMethod install_method)
{
    return FFI::webview_updates_from_repository(static_cast<FFI::InstallMethod>(install_method));
}

String describe_system_for_report()
{
    String lines;
    FFI::webview_describe_system_for_report(&SystemDescriptionFacts {}.ffi(), &lines, set_string);
    return lines;
}

void set_ui_toolkit_for_reports(String toolkit, String version, String platform)
{
    *s_ui_toolkit = move(toolkit);
    *s_ui_toolkit_version = move(version);
    *s_ui_platform = move(platform);
}

}
