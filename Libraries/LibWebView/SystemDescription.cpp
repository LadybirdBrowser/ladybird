/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibCore/System.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/SystemDescription.h>
#include <LibWebView/SystemDescriptionFFI.h>

#if defined(AK_OS_MACOS)
#    include <sys/sysctl.h>
#endif

#if !defined(AK_OS_WINDOWS)
#    include <sys/utsname.h>
#endif

namespace WebView {

static_assert(to_underlying(InstallMethod::DEB) == to_underlying(FFI::InstallMethod::Deb));
static_assert(to_underlying(InstallMethod::MacOSApp) == to_underlying(FFI::InstallMethod::MacOSApp));
static_assert(to_underlying(InstallMethod::RPM) == to_underlying(FFI::InstallMethod::Rpm));
static_assert(to_underlying(InstallMethod::Windows) == to_underlying(FFI::InstallMethod::Windows));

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

static ByteString kernel_release()
{
#if !defined(AK_OS_WINDOWS)
    utsname system {};
    if (uname(&system) == 0)
        return StringView { system.release, strnlen(system.release, sizeof(system.release)) };
#endif
    return {};
}

SystemDescriptionFacts::SystemDescriptionFacts()
    : m_kernel_release(kernel_release())
#if defined(AK_OS_MACOS)
    , m_macos_version(system_string("kern.osproductversion"))
#endif
    , m_facts {
        .resource_root = ffi_bytes(s_ladybird_resource_root),
        .kernel_release = ffi_bytes(m_kernel_release),
        .macos_version = ffi_bytes(m_macos_version),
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
