/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibIPC/File.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWebView/Export.h>

struct DBusConnection;
struct DBusMessage;
struct DBusMessageIter;

namespace WebView {

class DBusEventLoopConnection;
class ScreenCastPortal;
struct PortalOwnerChange;

// A session of the desktop's ScreenCast portal, for as long as which the desktop shares the source that the user chose
// in it. The session closes once the last reference to it goes, unless the desktop closed it before.
class WEBVIEW_API ScreenCastSession final
    : public RefCounted<ScreenCastSession>
    , public Weakable<ScreenCastSession> {
public:
    ~ScreenCastSession();

    bool is_closed() const { return m_is_closed; }
    void close();

    // Called once if the desktop closes the session, as when the user stops sharing in the desktop's own controls, the
    // source goes away, or the portal does.
    Function<void()> on_closed_by_desktop;

private:
    friend class ScreenCastPortal;

    ScreenCastSession(ScreenCastPortal&, ByteString handle);
    void did_close_from_desktop();

    WeakPtr<ScreenCastPortal> m_portal;
    ByteString m_handle;
    bool m_is_closed { false };
};

// What the user chose through the portal: the kind of source, the node that PipeWire has it as, whether the desktop
// draws the cursor into its frames, the connection to PipeWire that the portal opened, which reaches that node alone,
// and the session that keeps the source shared.
struct ScreenCastChoice {
    ScreenCapture::SurfaceKind kind { ScreenCapture::SurfaceKind::Monitor };
    u32 node_id { 0 };
    bool shows_cursor { false };
    IPC::File pipewire_remote;
    NonnullRefPtr<ScreenCastSession> session;
};

enum class ScreenCastFailure : u8 {
    CancelledByUser,
    // There is no portal, it has no ScreenCast interface, or it shares none of the kinds of source that were offered.
    NotAvailable,
    Failed,
};

// The client of the desktop's ScreenCast portal, which has the desktop ask the user to choose a monitor or a window to
// share. It reaches the portal over a private connection to the session bus, which it makes once it is first asked.
class WEBVIEW_API ScreenCastPortal final : public Weakable<ScreenCastPortal> {
public:
    AK_ALLOC_WITH_KMALLOC;

    ScreenCastPortal();
    ~ScreenCastPortal();

    using Answer = ErrorOr<ScreenCastChoice, ScreenCastFailure>;

    // Has the desktop ask the user to choose a source of a kind that the options offer, with the cursor in its frames
    // if that is wanted and the desktop can draw it there. The answer comes once, after this returns, unless the choice
    // is withdrawn first. The other function runs once no dialog of the choice can be open anymore, which can be after
    // the answer, or after the choice was withdrawn.
    void choose(u64 choice_id, ScreenCapture::SelectionOptions, bool show_cursor, Function<void(Answer)> on_answer, Function<void()> on_dialog_gone);
    // Closes the desktop's dialog of the choice, and the session that it opened, and leaves the choice unanswered. A
    // session that the portal makes for the choice after this is closed as soon as it is heard of.
    void withdraw(u64 choice_id);
    bool is_choosing(u64 choice_id) const;

private:
    friend class ScreenCastSession;

    struct Choice;
    enum class Step : u8;

    bool connect();
    void drop_connection();
    void did_receive_signal(DBusMessage&);
    void did_change_portal_owner(PortalOwnerChange const&);
    void portal_is_gone();
    void send_close(ByteString const& path, char const* interface);
    void close_request(Choice&);

    Choice* find_choice(u64 choice_id) const;
    ByteString next_handle_token();
    void read_properties(Choice&);
    void did_read_properties(Choice&, DBusMessage& reply);
    void send_request(Choice&, Step, char const* method, Function<void(DBusMessageIter& arguments)> append_arguments, Function<void(DBusMessageIter& options)> append_options);
    void did_reply_to_request(Choice&, Step, DBusMessage& reply);
    void did_respond(Choice&, DBusMessage& response);
    void did_respond_to_start(Choice&, DBusMessageIter& results);
    void open_pipewire_remote(Choice&);
    void did_open_pipewire_remote(Choice&, DBusMessage& reply);
    void answer(Choice&, Answer);
    void fail(Choice&, ScreenCastFailure);
    void forget(Choice&);

    DBusConnection* m_connection { nullptr };
    RefPtr<DBusEventLoopConnection> m_event_loop_connection;
    // The portal's own name on the bus, which every signal acted on has to come from.
    ByteString m_portal_unique_name;
    u64 m_next_token { 0 };

    Vector<NonnullRefPtr<Choice>> m_choices;
    Vector<WeakPtr<ScreenCastSession>> m_sessions;
};

}
