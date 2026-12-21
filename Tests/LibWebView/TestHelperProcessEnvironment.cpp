/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Environment.h>
#include <LibCore/InheritedHandles.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Process.h>

TEST_CASE(helper_environment_keeps_only_allowed_variables)
{
    MUST(Core::Environment::set("GITHUB_TOKEN"sv, "secret"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("LADYBIRD_TEST_SWITCH"sv, "1"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("LIBWEB_TEST_SWITCH"sv, "1"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("LC_ALL"sv, "en_US.UTF-8"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("HOME"sv, "/Users/test"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("https_proxy"sv, "http://proxy:3128"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("NO_PROXY"sv, "localhost"sv, Core::Environment::Overwrite::Yes));

    auto environment = WebView::Process::helper_process_environment(WebView::ProcessType::WebContent);
    EXPECT(environment.contains_slow("LADYBIRD_TEST_SWITCH=1"sv));
    EXPECT(environment.contains_slow("LIBWEB_TEST_SWITCH=1"sv));
    EXPECT(environment.contains_slow("LC_ALL=en_US.UTF-8"sv));
    EXPECT(environment.contains_slow("HOME=/Users/test"sv));
    EXPECT(!environment.contains_slow("GITHUB_TOKEN=secret"sv));

    EXPECT(!environment.contains_slow("https_proxy=http://proxy:3128"sv));
    auto request_server_environment = WebView::Process::helper_process_environment(WebView::ProcessType::RequestServer);
    EXPECT(!request_server_environment.contains_slow("https_proxy=http://proxy:3128"sv));
    EXPECT(!request_server_environment.contains_slow("NO_PROXY=localhost"sv));
    EXPECT(request_server_environment.contains_slow("LADYBIRD_TEST_SWITCH=1"sv));
    EXPECT(!request_server_environment.contains_slow("GITHUB_TOKEN=secret"sv));
}

TEST_CASE(helper_environment_keeps_loader_and_session_variables_out)
{
    MUST(Core::Environment::set("LD_PRELOAD"sv, "/tmp/evil.so"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("LD_LIBRARY_PATH"sv, "/tmp"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("DBUS_SESSION_BUS_ADDRESS"sv, "unix:path=/run/user/1000/bus"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("OPENSSL_CONF"sv, "/tmp/openssl.cnf"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("XDG_RUNTIME_DIR"sv, "/run/user/1000"sv, Core::Environment::Overwrite::Yes));

    for (auto type : { WebView::ProcessType::Compositor, WebView::ProcessType::WebContent, WebView::ProcessType::RequestServer, WebView::ProcessType::ImageDecoder, WebView::ProcessType::MediaServer, WebView::ProcessType::AudioServer }) {
        auto environment = WebView::Process::helper_process_environment(type);
        EXPECT(!environment.contains_slow("LD_PRELOAD=/tmp/evil.so"sv));
        EXPECT(!environment.contains_slow("LD_LIBRARY_PATH=/tmp"sv));
        EXPECT(!environment.contains_slow("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus"sv));
        EXPECT(!environment.contains_slow("OPENSSL_CONF=/tmp/openssl.cnf"sv));
        EXPECT(environment.contains_slow("XDG_RUNTIME_DIR=/run/user/1000"sv));
    }
}

TEST_CASE(helper_environment_gives_each_helper_only_its_own_configuration)
{
    MUST(Core::Environment::set("PULSE_SERVER"sv, "unix:/run/user/1000/pulse/native"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("XDG_CURRENT_DESKTOP"sv, "KDE:Plasma"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("MESA_VK_DEVICE_SELECT"sv, "1002:15bf"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("VK_ICD_FILENAMES"sv, "/usr/share/vulkan/icd.d/radeon_icd.json"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("SSL_CERT_FILE"sv, "/etc/ssl/cert.pem"sv, Core::Environment::Overwrite::Yes));

    // Only the AudioServer plays audio.
    auto web_content_environment = WebView::Process::helper_process_environment(WebView::ProcessType::WebContent);
    EXPECT(web_content_environment.contains_slow("XDG_CURRENT_DESKTOP=KDE:Plasma"sv));
    EXPECT(!web_content_environment.contains_slow("PULSE_SERVER=unix:/run/user/1000/pulse/native"sv));
    EXPECT(!web_content_environment.contains_slow("MESA_VK_DEVICE_SELECT=1002:15bf"sv));
    EXPECT(!web_content_environment.contains_slow("SSL_CERT_FILE=/etc/ssl/cert.pem"sv));
    auto media_server_environment = WebView::Process::helper_process_environment(WebView::ProcessType::MediaServer);
    EXPECT(!media_server_environment.contains_slow("PULSE_SERVER=unix:/run/user/1000/pulse/native"sv));
    EXPECT(!media_server_environment.contains_slow("MESA_VK_DEVICE_SELECT=1002:15bf"sv));
    EXPECT(!media_server_environment.contains_slow("SSL_CERT_FILE=/etc/ssl/cert.pem"sv));
    auto audio_server_environment = WebView::Process::helper_process_environment(WebView::ProcessType::AudioServer);
    EXPECT(audio_server_environment.contains_slow("PULSE_SERVER=unix:/run/user/1000/pulse/native"sv));
    EXPECT(!audio_server_environment.contains_slow("MESA_VK_DEVICE_SELECT=1002:15bf"sv));
    EXPECT(!audio_server_environment.contains_slow("SSL_CERT_FILE=/etc/ssl/cert.pem"sv));

    // Only the Compositor and the VideoDecoderServer talk to the GPU driver.
    auto compositor_environment = WebView::Process::helper_process_environment(WebView::ProcessType::Compositor);
    EXPECT(compositor_environment.contains_slow("XDG_CURRENT_DESKTOP=KDE:Plasma"sv));
    EXPECT(compositor_environment.contains_slow("MESA_VK_DEVICE_SELECT=1002:15bf"sv));
    EXPECT(compositor_environment.contains_slow("VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/radeon_icd.json"sv));
    EXPECT(!compositor_environment.contains_slow("PULSE_SERVER=unix:/run/user/1000/pulse/native"sv));

    // Only RequestServer verifies certificates.
    auto request_server_environment = WebView::Process::helper_process_environment(WebView::ProcessType::RequestServer);
    EXPECT(request_server_environment.contains_slow("SSL_CERT_FILE=/etc/ssl/cert.pem"sv));
    EXPECT(!request_server_environment.contains_slow("XDG_CURRENT_DESKTOP=KDE:Plasma"sv));
    EXPECT(!request_server_environment.contains_slow("VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/radeon_icd.json"sv));
}

#if defined(AK_OS_WINDOWS)
TEST_CASE(helper_environment_keeps_what_the_system_reads_on_windows)
{
    // Winsock does not start in a process that cannot find the system.
    MUST(Core::Environment::set("SystemRoot"sv, "C:\\Windows"sv, Core::Environment::Overwrite::Yes));
    // A name is the same name in any case.
    MUST(Core::Environment::set("ladybird_lowercase_switch"sv, "1"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("userprofile"sv, "C:\\Users\\test"sv, Core::Environment::Overwrite::Yes));
    // The Browser tells each helper where its own connections are, so one helper's are not another's to see.
    MUST(Core::Environment::set(Core::inherited_handles_environment_variable, "ipc:overlapped:4;handle-broker:overlapped:8"sv, Core::Environment::Overwrite::Yes));

    auto has_variable = [](Vector<ByteString> const& environment, StringView name, StringView value) {
        for (auto const& entry : environment) {
            auto separator = entry.find('=');
            if (!separator.has_value())
                continue;
            if (entry.substring_view(0, *separator).equals_ignoring_ascii_case(name) && entry.substring_view(*separator + 1) == value)
                return true;
        }
        return false;
    };

    for (auto type : { WebView::ProcessType::Compositor, WebView::ProcessType::WebContent, WebView::ProcessType::RequestServer, WebView::ProcessType::ImageDecoder }) {
        auto environment = WebView::Process::helper_process_environment(type);
        EXPECT(has_variable(environment, "SystemRoot"sv, "C:\\Windows"sv));
        EXPECT(has_variable(environment, "LADYBIRD_LOWERCASE_SWITCH"sv, "1"sv));
        EXPECT(has_variable(environment, "USERPROFILE"sv, "C:\\Users\\test"sv));
        EXPECT(!has_variable(environment, Core::inherited_handles_environment_variable, "ipc:overlapped:4;handle-broker:overlapped:8"sv));
    }
}
#endif

TEST_CASE(helper_environment_disables_driver_shader_caches_on_disk_in_gpu_helpers)
{
    MUST(Core::Environment::set("MESA_SHADER_CACHE_DIR"sv, "/tmp/mesa"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("MESA_SHADER_CACHE_DISABLE"sv, "false"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("MESA_GLSL_CACHE_DIR"sv, "/tmp/glsl"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("MESA_GLSL_CACHE_DISABLE"sv, "false"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("MESA_DISK_CACHE_SINGLE_FILE"sv, "1"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("__GL_SHADER_DISK_CACHE"sv, "1"sv, Core::Environment::Overwrite::Yes));
    MUST(Core::Environment::set("__GL_SHADER_DISK_CACHE_PATH"sv, "/tmp/nvidia"sv, Core::Environment::Overwrite::Yes));

    for (auto type : { WebView::ProcessType::Compositor, WebView::ProcessType::VideoDecoderServer }) {
        auto environment = WebView::Process::helper_process_environment(type);
        Vector<ByteString> shader_cache_entries;
        for (auto const& entry : environment) {
            if (entry.starts_with("MESA_SHADER_CACHE_"sv) || entry.starts_with("MESA_GLSL_CACHE_"sv) || entry.starts_with("MESA_DISK_CACHE_"sv) || entry.starts_with("__GL_SHADER_DISK_CACHE"sv))
                shader_cache_entries.append(entry);
        }
        EXPECT_EQ(shader_cache_entries.size(), 3u);
        EXPECT(shader_cache_entries.contains_slow("MESA_SHADER_CACHE_DISABLE=true"sv));
        EXPECT(shader_cache_entries.contains_slow("MESA_GLSL_CACHE_DISABLE=true"sv));
        EXPECT(shader_cache_entries.contains_slow("__GL_SHADER_DISK_CACHE=0"sv));
    }

    for (auto type : { WebView::ProcessType::WebContent, WebView::ProcessType::RequestServer, WebView::ProcessType::ImageDecoder, WebView::ProcessType::MediaServer, WebView::ProcessType::AudioServer }) {
        auto environment = WebView::Process::helper_process_environment(type);
        EXPECT(!any_of(environment, [](auto const& entry) { return entry.starts_with("MESA_"sv) || entry.starts_with("__GL_"sv); }));
    }
}
