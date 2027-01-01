/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibDevTools/Forward.h>
#include <LibDevTools/RustFFI.h>
#include <LibURL/Forward.h>

namespace DevTools {

using CloseReason = FFI::CloseReason;
using SessionID = u64;

// Serves any number of sessions of the Firefox DevTools protocol, each of which has one client. A client is inside of
// the browser, or is another program on this machine that connects to the port that listen() opens.
class DEVTOOLS_API DevToolsServer : public Weakable<DevToolsServer> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullOwnPtr<DevToolsServer> create(DevToolsDelegate&);
    ~DevToolsServer();

    // What takes the packets of a session to its client. The server may be called from inside of both, but not destroyed.
    struct Client {
        AK_ALLOC_WITH_KMALLOC;

        // One packet, which is the text of a JSON object.
        Function<void(StringView packet)> on_packet;
        // The session ended, whoever ended it. This is the last call, and comes exactly once. With
        // CloseReason::ServerClosed, the server is going away and must not be called any more.
        Function<void(CloseReason)> on_close;
    };

    // Opens a session that reaches nothing but the tab of the view. The client gets the greeting of the server before
    // this returns. One session at a time can inspect a tab: a client that asks for the watcher of a tab that another
    // one inspects gets the error "tabInUse".
    SessionID open_session(u64 view_id, Client);
    // Takes one packet of the client, which is handled from the event loop. Any text is safe to pass.
    void receive(SessionID, StringView packet);
    // The client has received that many packets since the session was opened. A session whose client does not say so ends
    // with CloseReason::TooMuchData once that was sent 128 MiB.
    void packets_received(SessionID, u64 total_count);
    // Does nothing if the session has ended.
    void close_session(SessionID, CloseReason);

    // Ends the session that inspects the tab, if there is one, with CloseReason::TakenOver.
    void take_over(u64 view_id);
    // The session that inspects the tab, if there is one.
    Optional<SessionID> session_inspecting(u64 view_id) const;

    // The tab is gone, and so are the sessions for it alone.
    void view_closed(u64 view_id);
    // Tabs were opened, closed, or changed their URL or title.
    void refresh_tab_list();

    // Lets other programs on this machine connect, one at a time. These can reach all tabs.
    ErrorOr<void> listen(u16 port);
    // Ends the session of the program that is connected, and no other one.
    void stop_listening();
    Optional<u16> local_port() const;
    // The session of the program that is connected.
    Optional<SessionID> connected_session() const;

    // For tests: whether the session has the actor, and how many it has with the text in their name.
    bool has_actor(SessionID, StringView name) const;
    size_t count_actors(SessionID, StringView text) const;

private:
    explicit DevToolsServer(DevToolsDelegate&);

    SessionID open_session(Optional<u64> view_id, FFI::Framing, Client);
    ErrorOr<void> on_new_connection();

    DevToolsDelegate& m_delegate;
    NonnullOwnPtr<DevToolsHost> m_host;

    RefPtr<Core::TCPServer> m_tcp_server;
    RefPtr<Connection> m_connection;
    SessionID m_connected_session { 0 };
};

// What names the storage of pages with the URL to a client, or nothing if they have none to show.
DEVTOOLS_API Optional<String> storage_host_for_url(StringView);
DEVTOOLS_API Optional<String> storage_host_for_url(URL::URL const&);
// The key of the bottle a storage host's pages keep their storage in, or none when pages of that host have no storage
// (an "about:" or "javascript:" host, e.g.).
DEVTOOLS_API Optional<String> storage_key_for_host(StringView);

}
