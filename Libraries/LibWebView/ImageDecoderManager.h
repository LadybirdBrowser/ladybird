/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

class ImageDecoderServerEndpoint;

namespace WebView {

// Launches ImageDecoders as processes first ask for them, and ends each once each process it serves is gone or has let go
// of it.
//
// A compromised decoder sees all its clients' images, so sharing stays within one site and browsing session.
class WEBVIEW_API ImageDecoderManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ImageDecoderManager& the();

    ImageDecoderManager();
    ~ImageDecoderManager();

    // Connects a renderer or worker to the ImageDecoder of its site, or to one of its own if it has no site, launching
    // one if need be. A process that lost its decoder asks here again, and gets a new one. A worker can outlive its
    // session, in which case it has none and shares with nobody.
    ErrorOr<void> connect_new_client(u64 client_child_id, RefPtr<BrowsingSession> const&, Optional<Utf16String> site, IPC::ChannelEnd<ImageDecoderServerEndpoint> client);

    // The browser decodes the images that it shows of its own, as the icons of extensions, in a decoder too, never in its
    // own process. That decoder serves nothing else. The browser is no child process, so it counts as the child with
    // the ID 0, which none has, and lets go of its client with process_did_release_decoder(browser_client_id).
    static constexpr u64 browser_client_id = 0;
    ErrorOr<void> connect_browser_client(IPC::ChannelEnd<ImageDecoderServerEndpoint> client) { return connect_new_client(browser_client_id, nullptr, {}, move(client)); }

    // Connects a renderer or worker that asked for a decoder, which may have exited by the time its request is handled.
    // One that gets no decoder loses its connection. Each of them has one client at a time, and keeps its generation in
    // `client_generation`; see below.
    void connect_requesting_process(u64 client_child_id, RefPtr<BrowsingSession> const&, Optional<Utf16String> site, IPC::ChannelEnd<ImageDecoderServerEndpoint> client, Optional<u64>& client_generation);

    // Lets go of one client that a process connected to its decoder, which ends once no process has a client left.
    void process_did_release_decoder(u64 client_child_id);

    // NB: Releasing a client of a decoder that died must not count against its replacement.
    u64 client_generation(u64 client_child_id) const { return m_client_generations.get(client_child_id).value_or(0); }
    void note_connected_client(u64 client_child_id, Optional<u64>& client_generation);
    void process_did_release_decoder(u64 client_child_id, u64 client_generation);

    void process_did_exit(u64 child_id);

private:
    struct Instance {
        NonnullRefPtr<ImageDecoderControlClient> control_client;
        WeakPtr<BrowsingSession> session;
        Optional<Utf16String> site;
        // NB: The threads of a process each have a client of their own, and they let go of them one at a time.
        HashMap<u64, size_t> client_counts;
    };

    void did_lose_decoder(Instance const&);

    Vector<Instance> m_instances;
    HashMap<u64, u64> m_client_generations;
};

}
