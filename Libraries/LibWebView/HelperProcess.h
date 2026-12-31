/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibIPC/ChannelEnd.h>
#include <LibMediaClient/MediaServerControllerClient.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Forward.h>
#include <LibWebView/Options.h>
#include <LibWebView/WebContentClient.h>
#include <RequestServer/SiteBinding.h>

class AudioServerEndpoint;
class CameraServerEndpoint;
class MediaServerEndpoint;
class RequestClientEndpoint;
class WebRTCClientServerEndpoint;

namespace WebView {

// How long a helper gets to answer a request that the browser waits for.
constexpr inline auto helper_response_timeout = AK::Duration::from_seconds(30);

// When a helper that is asked now has to have answered. A helper that the user debugs gets as long as it takes.
WEBVIEW_API MonotonicTime deadline_for_helper_response();

// Ends the helper at the other end of the connection, and closes the connection.
WEBVIEW_API void end_unresponsive_helper(IPC::ConnectionBase&);

// Whether the helper is there to be handed the end of a channel. A helper that has ended is noticed at once, even if the
// event loop has yet to hear of it.
template<typename ClientType>
bool is_helper_running(RefPtr<ClientType> const& client)
{
    if (!client || !client->is_open())
        return false;
    client->transport().wait_until_incoming_is_current();
    return client->is_open();
}

// The callback of a request that a helper that works replies to right away. A helper that does not reply in time is
// ended, which is handled like a helper that crashed.
WEBVIEW_API IPC::ReplyCallback<void> expect_helper_to_reply(IPC::ConnectionBase&, Function<void()> on_reply = {});

// Asks a helper for something that the browser cannot go on without, such as a connection for another process. The
// browser's main thread waits for the response, so a helper that is running but never responds would stop the whole
// browser. Such a helper is ended instead, which is handled like a helper that crashed.
template<typename RequestType, typename ClientType, typename... Args>
OwnPtr<typename RequestType::ResponseType> send_sync_to_helper(ClientType& client, Args&&... args)
{
    auto deadline = deadline_for_helper_response();
    auto response = client.template send_sync_until<RequestType>(deadline, forward<Args>(args)...);
    // NB: A wait that ends before its deadline found the helper gone, which the connection handles by itself. A socket
    //     stays open until then, so the connection being open does not tell the two apart.
    if (!response && client.is_open() && MonotonicTime::now() >= deadline)
        end_unresponsive_helper(client);
    return response;
}

// Sends a helper a synchronous request without waiting for the response. Whatever is sent on the connection later still
// arrives after it. This is for a helper that is starting, which would take a while to respond.
template<typename RequestType, typename ClientType, typename... Args>
void send_to_helper_without_waiting(ClientType& client, Function<void()> on_response, Args&&... args)
{
    auto on_reply = expect_helper_to_reply(client, move(on_response));
    auto terms = on_reply.terms();
    auto deliver = [on_reply = move(on_reply)](IPC::ReplyOr<NonnullOwnPtr<IPC::Message>> response) {
        if (response.is_error())
            on_reply.deliver(response.release_error());
        else
            on_reply.deliver({});
    };
    auto request = MUST(RequestType(forward<Args>(args)...).encode());
    client.send_request(request, RequestType::ResponseType::static_message_id(), { move(deliver), move(terms) });
}

WEBVIEW_API ErrorOr<NonnullRefPtr<WebView::WebContentClient>> launch_web_content_process(BrowsingSession&, Web::PageId initial_page_id, Web::HTML::CrossProcessId root_navigable_id);

WEBVIEW_API ErrorOr<NonnullRefPtr<MediaClient::MediaServerControllerClient>> launch_media_server_process(u64 owner_child_id, IsPrivate);
WEBVIEW_API ErrorOr<NonnullRefPtr<AudioServerControlClient>> launch_audio_server_process(u64 owner_child_id, IsPrivate);
enum class VideoDecoderServerPurpose : u8 {
    Decoding,
    CapabilitiesQuery,
};
WEBVIEW_API ErrorOr<NonnullRefPtr<VideoDecoderServerControlClient>> launch_video_decoder_server_process(Optional<u64> owner_child_id, IsPrivate, Optional<Gfx::GpuDeviceIdentity> const&, Optional<Gfx::DrmRenderNode>, VideoDecoderServerPurpose);
// Launches a VideoDecoderServer only to ask what its decoders can decode on the given GPU. If this fails, no server could
// be launched, and there is no reply.
WEBVIEW_API ErrorOr<void> query_video_decoder_capabilities(Optional<Gfx::GpuDeviceIdentity> const&, Optional<Gfx::DrmRenderNode>, Function<void(IPC::ReplyOr<ByteBuffer>)> on_reply);
WEBVIEW_API void shut_down_video_decoder_servers();
// A server that crashed or was ended by anything but the Browser counts towards keeping new VideoDecoderServers from
// launching for a while, as one found stuck does.
WEBVIEW_API void video_decoder_server_exited(u64 child_id, bool was_lost);
// The features are the Compositor's own, in the text form of PlatformFeatures::ProcessFeatures.
WEBVIEW_API ErrorOr<NonnullRefPtr<WebView::CompositorClient>> launch_compositor_process(ByteString const& platform_features);
// Whether a launch waits until the RequestServer has started, and fails if it ends before that.
enum class WaitForStart : u8 {
    No,
    Yes,
};
// Serves the given site's partitions, or all partitions if site is empty.
// The callback is called once the RequestServer has started, unless the launch waited for that.
WEBVIEW_API ErrorOr<NonnullRefPtr<Requests::RequestControlClient>> launch_request_server_process(ByteString const& cache_path, Optional<Utf16String> const& site, IsPrivate, HTTPDiskCacheMode, WaitForStart, Function<void()> on_started);
WEBVIEW_API void apply_dns_settings(Requests::RequestControlClient&);

// Launches an ImageDecoder, which is listed with the given site, or with the given process if it serves no site.
WEBVIEW_API ErrorOr<NonnullRefPtr<ImageDecoderControlClient>> launch_image_decoder_process(u64 owner_child_id, IsPrivate, Optional<Utf16String> const& site);

// Launches a WebRTCClient that serves the given renderer alone, over the channel whose other end the renderer has, and
// ends any helper the renderer had before. The helper exits once the renderer's end is gone.
WEBVIEW_API ErrorOr<void> launch_webrtc_client_process(WebContentClient&, IPC::ChannelEnd<WebRTCClientServerEndpoint> const&);

struct RequestServerClientConnection {
    IPC::ChannelEnd<RequestClientEndpoint> end;
    int client_id { -1 };
};

// A new client of the session's RequestServer with no site. The client uses the cookies of the given session, which
// must be the session of the process the client is for.
WEBVIEW_API ErrorOr<RequestServerClientConnection> connect_new_request_server_client(BrowsingSession&, RequestServer::SiteBinding);
// Hands a client to an AudioServer, for a process that has no way to reach one.
using AudioServerConnector = Function<ErrorOr<void>(IPC::ChannelEnd<AudioServerEndpoint> client)>;
// Names a tab's mix in the AudioServer. Every renderer and worker gets one of its own, and every process
// that plays on its behalf plays into the same mix.
WEBVIEW_API u64 allocate_audio_tab_id();
// Launches the AudioServer for a renderer if it has none, keeping its controller connection in the given slot. The
// server is listed with the renderer's process, which the owner child ID names.
WEBVIEW_API ErrorOr<void> ensure_audio_server_is_running(RefPtr<AudioServerControlClient>& controller, u64 owner_child_id, IsPrivate);
// Connects a new client to a running AudioServer as a member of the given tab's mix, or fails without launching
// another, so that whoever launched the server can tell its replacement what it needs to know first.
WEBVIEW_API ErrorOr<void> connect_new_audio_server_client(AudioServerControlClient& controller, u64 audio_tab_id, IPC::ChannelEnd<AudioServerEndpoint> client);
// Launches the CameraServer for a renderer if it has none, keeping its controller connection in the given slot. The
// server is listed with the renderer's process, which the owner child ID names.
WEBVIEW_API ErrorOr<void> ensure_camera_server_is_running(RefPtr<CameraServerControlClient>& controller, u64 owner_child_id, IsPrivate);
// Connects a new client to a running CameraServer as a member of the given tab, or fails without launching another, so
// that whoever launched the server can tell its replacement what it needs to know first.
WEBVIEW_API ErrorOr<void> connect_new_camera_server_client(CameraServerControlClient& controller, u64 tab_id, IPC::ChannelEnd<CameraServerEndpoint> client);
// Launches a ScreenCaptureServer for a renderer, listed with the renderer's process, which the owner child ID names. A
// headless browser, and one that runs tests, gets one whose sources are synthetic.
WEBVIEW_API ErrorOr<NonnullRefPtr<ScreenCaptureServerControlClient>> launch_screen_capture_server_process(u64 owner_child_id, IsPrivate);
// Whether the ScreenCaptureServers that this launches have synthetic sources.
WEBVIEW_API bool screen_capture_server_uses_synthetic_sources();
// Launches a MediaServer for the client of a renderer or worker, keeping its controller connection in the given slot in
// place of the last one. The server reaches an AudioServer through connect_audio_server, and its VideoDecoderServer
// through the Browser, which launches one for it on request. Both servers it launches are listed with the renderer's
// process, which the owner child ID names.
WEBVIEW_API ErrorOr<void> connect_new_media_server_client(RefPtr<MediaClient::MediaServerControllerClient>& controller, u64 owner_child_id, IsPrivate, IPC::ChannelEnd<MediaServerEndpoint> client, AudioServerConnector connect_audio_server);

}
