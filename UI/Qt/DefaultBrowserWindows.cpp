/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/Array.h>
#include <AK/ScopeGuard.h>
#include <AK/Utf16View.h>
#include <LibCore/System.h>
#include <UI/Qt/DefaultBrowserWindows.h>

#include <AK/Windows.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <shobjidl.h>

#include <wrl/client.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;
using WebView::DefaultBrowserStatus;
using WebView::MakeDefaultBrowserResult;

static constexpr StringView application_name = LADYBIRD_WINDOWS_APPLICATION_NAME ""sv;
static constexpr StringView application_description = LADYBIRD_WINDOWS_APPLICATION_DESCRIPTION ""sv;
static constexpr StringView prog_id_name = LADYBIRD_WINDOWS_PROG_ID ""sv;
static constexpr StringView registered_applications_key = "Software\\RegisteredApplications"sv;

static constexpr Array url_schemes { "http"sv, "https"sv };
static constexpr Array file_extensions { ".htm"sv, ".html"sv, ".xht"sv, ".xhtml"sv };

static ByteString prog_id_key()
{
    return ByteString::formatted("Software\\Classes\\{}", prog_id_name);
}

static ByteString start_menu_internet_key()
{
    return ByteString::formatted("Software\\Clients\\StartMenuInternet\\{}", application_name);
}

static ByteString capabilities_key()
{
    return ByteString::formatted("{}\\Capabilities", start_menu_internet_key());
}

static Optional<ByteString> from_wide_string(wchar_t const* text, size_t length)
{
    auto utf8 = Utf16View { reinterpret_cast<char16_t const*>(text), length }.to_utf8();
    if (utf8.is_error())
        return {};
    return utf8.value().to_byte_string();
}

static Optional<BY_HANDLE_FILE_INFORMATION> identity_of_file(StringView path)
{
    auto wide_path = to_wide_string(path);
    if (wide_path.is_error())
        return {};

    auto* file = CreateFileW(wide_path.value().data(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr);
    if (file == INVALID_HANDLE_VALUE)
        return {};
    ScopeGuard close_file = [&] {
        CloseHandle(file);
    };

    BY_HANDLE_FILE_INFORMATION information {};
    if (!GetFileInformationByHandle(file, &information))
        return {};
    return information;
}

static bool are_same_file(StringView first_path, StringView second_path)
{
    auto first = identity_of_file(first_path);
    auto second = identity_of_file(second_path);
    if (!first.has_value() || !second.has_value())
        return false;

    return first->dwVolumeSerialNumber == second->dwVolumeSerialNumber
        && first->nFileIndexHigh == second->nFileIndexHigh
        && first->nFileIndexLow == second->nFileIndexLow;
}

static Optional<ByteString> program_that_opens_prog_id()
{
    auto prog_id = MUST(to_wide_string(prog_id_name));

    DWORD length = 0;
    if (AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_EXECUTABLE, prog_id.data(), L"open", nullptr, &length) != S_FALSE)
        return {};

    Vector<wchar_t> program;
    program.resize(length);
    if (AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_EXECUTABLE, prog_id.data(), L"open", program.data(), &length) != S_OK || length == 0)
        return {};

    return from_wide_string(program.data(), length - 1);
}

static bool is_registered_in(HKEY root)
{
    auto key = MUST(to_wide_string(registered_applications_key));
    auto name = MUST(to_wide_string(application_name));
    return RegGetValueW(root, key.data(), name.data(), RRF_RT_REG_SZ, nullptr, nullptr, nullptr) == ERROR_SUCCESS;
}

static bool opens_links_with_scheme(IApplicationAssociationRegistration& registration, StringView scheme)
{
    auto wide_scheme = MUST(to_wide_string(scheme));

    LPWSTR handler = nullptr;
    if (FAILED(registration.QueryCurrentDefault(wide_scheme.data(), AT_URLPROTOCOL, AL_EFFECTIVE, &handler)))
        return false;
    ScopeGuard free_handler = [&] {
        CoTaskMemFree(handler);
    };

    auto handler_name = from_wide_string(handler, wcslen(handler));
    return handler_name.has_value() && handler_name->equals_ignoring_ascii_case(prog_id_name);
}

static ErrorOr<void> set_value_for_current_user(StringView key, StringView name, StringView value)
{
    auto wide_key = TRY(to_wide_string(key));
    auto wide_name = TRY(to_wide_string(name));
    auto wide_value = TRY(to_wide_string(value));
    auto size = static_cast<DWORD>(wide_value.size() * sizeof(wchar_t));

    if (auto error = RegSetKeyValueW(HKEY_CURRENT_USER, wide_key.data(), wide_name.data(), REG_SZ, wide_value.data(), size); error != ERROR_SUCCESS)
        return Error::from_windows_error(static_cast<u32>(error));
    return {};
}

static ErrorOr<void> register_for_current_user(StringView executable_path)
{
    auto icon = ByteString::formatted("{},0", executable_path);
    auto command_that_opens_links = ByteString::formatted("\"{}\" -- \"%1\"", executable_path);
    auto command_that_opens_browser = ByteString::formatted("\"{}\"", executable_path);

    auto prog_id = prog_id_key();
    TRY(set_value_for_current_user(prog_id, {}, ByteString::formatted("{} HTML Document", application_name)));
    TRY(set_value_for_current_user(ByteString::formatted("{}\\DefaultIcon", prog_id), {}, icon));
    TRY(set_value_for_current_user(ByteString::formatted("{}\\shell\\open\\command", prog_id), {}, command_that_opens_links));
    for (auto extension : file_extensions)
        TRY(set_value_for_current_user(ByteString::formatted("Software\\Classes\\{}\\OpenWithProgids", extension), prog_id_name, {}));

    auto client = start_menu_internet_key();
    TRY(set_value_for_current_user(client, {}, application_name));
    TRY(set_value_for_current_user(ByteString::formatted("{}\\DefaultIcon", client), {}, icon));
    TRY(set_value_for_current_user(ByteString::formatted("{}\\shell\\open\\command", client), {}, command_that_opens_browser));

    auto capabilities = capabilities_key();
    TRY(set_value_for_current_user(capabilities, "ApplicationName"sv, application_name));
    TRY(set_value_for_current_user(capabilities, "ApplicationDescription"sv, application_description));
    TRY(set_value_for_current_user(capabilities, "ApplicationIcon"sv, icon));
    for (auto scheme : url_schemes)
        TRY(set_value_for_current_user(ByteString::formatted("{}\\URLAssociations", capabilities), scheme, prog_id_name));
    for (auto extension : file_extensions)
        TRY(set_value_for_current_user(ByteString::formatted("{}\\FileAssociations", capabilities), extension, prog_id_name));
    TRY(set_value_for_current_user(ByteString::formatted("{}\\StartMenu", capabilities), "StartMenuInternet"sv, application_name));

    TRY(set_value_for_current_user(registered_applications_key, application_name, capabilities));

    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, nullptr, nullptr);
    return {};
}

static bool is_windows_11_or_later()
{
    OSVERSIONINFOEXW version {};
    version.dwOSVersionInfoSize = sizeof(version);
    version.dwMajorVersion = 10;
    version.dwBuildNumber = 22000;

    DWORDLONG condition = 0;
    VER_SET_CONDITION(condition, VER_MAJORVERSION, VER_GREATER_EQUAL);
    VER_SET_CONDITION(condition, VER_BUILDNUMBER, VER_GREATER_EQUAL);
    return VerifyVersionInfoW(&version, VER_MAJORVERSION | VER_BUILDNUMBER, condition);
}

static ErrorOr<void> open_default_apps_settings()
{
    ByteString settings_uri = "ms-settings:defaultapps"sv;
    if (is_windows_11_or_later()) {
        auto registration_scope = is_registered_in(HKEY_CURRENT_USER) || !is_registered_in(HKEY_LOCAL_MACHINE)
            ? "registeredAppUser"sv
            : "registeredAppMachine"sv;
        settings_uri = ByteString::formatted("{}?{}={}", settings_uri, registration_scope, application_name);
    }

    auto wide_settings_uri = TRY(to_wide_string(settings_uri));

    SHELLEXECUTEINFOW execute_info {};
    execute_info.cbSize = sizeof(execute_info);
    execute_info.fMask = SEE_MASK_FLAG_NO_UI;
    execute_info.lpFile = wide_settings_uri.data();
    execute_info.nShow = SW_SHOWNORMAL;
    if (!ShellExecuteExW(&execute_info))
        return Error::from_windows_error();
    return {};
}

static String system_message_of(Error const& error)
{
    if (error.is_windows_error()) {
        wchar_t* message = nullptr;
        auto length = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            nullptr, static_cast<DWORD>(error.code()), 0, reinterpret_cast<wchar_t*>(&message), 0, nullptr);
        if (length != 0) {
            ScopeGuard free_message = [&] {
                LocalFree(message);
            };
            if (auto text = Utf16View { reinterpret_cast<char16_t const*>(message), length }.to_utf8(); !text.is_error())
                return MUST(text.value().trim_ascii_whitespace());
        }
    }
    return MUST(String::formatted("{}", error));
}

DefaultBrowserWindows::DefaultBrowserWindows()
{
    if (auto executable_path = Core::System::current_executable_path(); !executable_path.is_error())
        m_executable_path = executable_path.release_value();
    refresh();
}

bool DefaultBrowserWindows::prog_id_opens_this_browser() const
{
    auto program = program_that_opens_prog_id();
    return program.has_value() && are_same_file(*program, *m_executable_path);
}

bool DefaultBrowserWindows::is_registered_for_this_browser() const
{
    return (is_registered_in(HKEY_CURRENT_USER) || is_registered_in(HKEY_LOCAL_MACHINE)) && prog_id_opens_this_browser();
}

void DefaultBrowserWindows::refresh()
{
    if (!m_executable_path.has_value()) {
        did_read_status(DefaultBrowserStatus::Unavailable);
        return;
    }

    ComPtr<IApplicationAssociationRegistration> registration;
    if (FAILED(CoCreateInstance(CLSID_ApplicationAssociationRegistration, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&registration)))) {
        did_read_status(DefaultBrowserStatus::Unavailable);
        return;
    }

    auto opens_links = all_of(url_schemes, [&](auto scheme) { return opens_links_with_scheme(*registration.Get(), scheme); });
    auto is_default = opens_links && prog_id_opens_this_browser();
    did_read_status(is_default ? DefaultBrowserStatus::Default : DefaultBrowserStatus::NotDefault);
}

ErrorOr<void> DefaultBrowserWindows::ask_windows_to_make_this_the_default()
{
    if (!is_registered_for_this_browser())
        TRY(register_for_current_user(*m_executable_path));

    refresh();
    if (status() == DefaultBrowserStatus::Default)
        return {};

    return open_default_apps_settings();
}

void DefaultBrowserWindows::make_default(Function<void(MakeDefaultBrowserResult const&)> on_complete)
{
    if (!m_executable_path.has_value()) {
        on_complete({ .failed = true, .system_message = {} });
        return;
    }

    if (auto result = ask_windows_to_make_this_the_default(); result.is_error()) {
        warnln("Unable to make Ladybird the default browser: {}", result.error());
        on_complete({ .failed = true, .system_message = system_message_of(result.error()) });
        return;
    }
    on_complete({});
}

}
