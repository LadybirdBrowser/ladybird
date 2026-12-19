/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AudioServer/SandboxPolicy.h>
#include <CameraServer/SandboxPolicy.h>
#include <Compositor/SandboxPolicy.h>
#include <ImageDecoder/SandboxPolicy.h>
#include <LibTest/TestCase.h>
#include <MediaServer/SandboxPolicy.h>
#include <RequestServer/SandboxPolicy.h>
#include <ScreenCaptureServer/SandboxPolicy.h>
#include <Services/RendererSandboxPolicy.h>
#include <VideoDecoderServer/SandboxPolicy.h>
#include <WebRTCClient/SandboxPolicy.h>

// Each helper says what it may reach in one policy, which its launcher and the helper itself both read, on every
// platform. These tests hold each policy to what its helper needs, so that widening one is a change somebody makes on
// purpose.

using Sandbox::Access;
using Sandbox::NetworkAccess;
using Sandbox::SystemService;

static void expect_path(Sandbox::Policy const& policy, size_t index, StringView path, Access access)
{
    EXPECT(index < policy.paths.size());
    if (index >= policy.paths.size())
        return;
    EXPECT_EQ(policy.paths[index].path, path);
    EXPECT(policy.paths[index].access == access);
}

TEST_CASE(audio_server_reaches_only_the_audio_of_the_system)
{
    auto policy = AudioServer::sandbox_policy();
    EXPECT_EQ(policy.name, "audio"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == SystemService::Audio);
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(camera_server_reaches_only_the_cameras_of_the_system)
{
    auto policy = CameraServer::sandbox_policy();
    EXPECT_EQ(policy.name, "camera"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == SystemService::Camera);
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(compositor_reads_its_fonts_and_draws)
{
    auto policy = Compositor::sandbox_policy("/resources"sv);
    EXPECT_EQ(policy.name, "gpu"sv);
    EXPECT_EQ(policy.paths.size(), 1u);
    expect_path(policy, 0, "/resources/fonts"sv, Access::ReadOnly);
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == (SystemService::Fonts | SystemService::GPU | SystemService::SharedSurfaces | SystemService::Display));
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(image_decoder_reaches_no_file_and_no_network)
{
    auto policy = ImageDecoder::sandbox_policy();
    EXPECT_EQ(policy.name, "image"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == SystemService::SharedSurfaces);
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(media_server_decodes_and_plays_nothing)
{
    auto policy = MediaServer::sandbox_policy();
    EXPECT_EQ(policy.name, "media"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == (SystemService::AudioDecoding | SystemService::SharedSurfaces));
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(request_server_writes_only_to_its_disk_cache)
{
    Vector<ByteString> certificates { "/certificates/one.pem", "/certificates/two.pem" };
    Vector<ByteString> substituted_files { "/substituted/page.html" };
    auto policy = RequestServer::sandbox_policy(certificates, substituted_files, "/cache/site"sv);
    EXPECT_EQ(policy.name, "net"sv);
    EXPECT_EQ(policy.paths.size(), 4u);
    expect_path(policy, 0, "/certificates/one.pem"sv, Access::ReadOnly);
    expect_path(policy, 1, "/certificates/two.pem"sv, Access::ReadOnly);
    expect_path(policy, 2, "/substituted/page.html"sv, Access::ReadOnly);
    expect_path(policy, 3, "/cache/site"sv, Access::ReadWrite);
    EXPECT(policy.network_access == NetworkAccess::Allowed);
    EXPECT(policy.system_services == SystemService::None);
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(request_server_without_a_disk_cache_writes_nowhere)
{
    auto policy = RequestServer::sandbox_policy({}, {}, {});
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Allowed);
}

TEST_CASE(screen_capture_server_reaches_only_the_capture_of_the_system)
{
    auto policy = ScreenCaptureServer::sandbox_policy();
    EXPECT_EQ(policy.name, "screen"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
#if defined(AK_OS_MACOS)
    EXPECT(policy.system_services == (SystemService::ScreenCapture | SystemService::SharedSurfaces));
#elif defined(AK_OS_WINDOWS) || defined(AK_OS_LINUX)
    // The frames that the server converts reach the renderer in shared memory.
    EXPECT(policy.system_services == SystemService::ScreenCapture);
#else
    // Only macOS, Windows and Linux have a way for the server to capture the screen so far, and elsewhere its sources
    // are synthetic.
    EXPECT(policy.system_services == SystemService::None);
#endif
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(video_decoder_server_reaches_only_the_decoders_of_the_system)
{
    auto policy = VideoDecoderServer::sandbox_policy();
    EXPECT_EQ(policy.name, "video"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == (SystemService::VideoDecoding | SystemService::SharedSurfaces));
    EXPECT(policy.child_executables.is_empty());
}

TEST_CASE(webrtc_client_exchanges_datagrams_or_nothing)
{
    auto policy = WebRTCClient::sandbox_policy(WebRTCClient::NetworkAccess::Allowed);
    EXPECT_EQ(policy.name, "webrtc"sv);
    EXPECT(policy.paths.is_empty());
    EXPECT(policy.network_access == NetworkAccess::Datagrams);
    EXPECT(policy.system_services == SystemService::None);
    EXPECT(policy.child_executables.is_empty());

    auto policy_without_network = WebRTCClient::sandbox_policy(WebRTCClient::NetworkAccess::Denied);
    EXPECT_EQ(policy_without_network.name, "webrtc"sv);
    EXPECT(policy_without_network.network_access == NetworkAccess::Denied);
}

TEST_CASE(renderer_reads_its_resources_and_reaches_no_network)
{
    auto policy = RendererSandbox::sandbox_policy("/resources"sv);
    EXPECT_EQ(policy.name, "render"sv);
    EXPECT_EQ(policy.paths.size(), 1u);
    expect_path(policy, 0, "/resources"sv, Access::ReadOnly);
    EXPECT(policy.network_access == NetworkAccess::Denied);
    EXPECT(policy.system_services == (SystemService::Fonts | SystemService::SharedSurfaces | SystemService::JIT));
    EXPECT(policy.child_executables.is_empty());
}
