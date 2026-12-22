/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibIPC/Reply.h>
#include <LibScreenCapture/DisplayCaptureRequest.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

#if defined(AK_OS_LINUX)
#    include <AK/HashMap.h>
#    include <AK/OwnPtr.h>
#    include <LibWebView/ScreenCastPortal.h>
#endif

namespace WebView {

namespace FFI {

struct FfiDisplayCapture;
struct FfiDisplayCaptureEvent;

}

// What the user chose in the browser's own picker, as the UI says, or through the desktop's ScreenCast portal: the
// platform's handle of a monitor or a window, such as an HMONITOR or an HWND on Windows or the node of PipeWire that the
// portal names on Linux, and what it is called, which the portal does not say.
struct DisplayCaptureChoice {
    ScreenCapture::SurfaceKind kind { ScreenCapture::SurfaceKind::Monitor };
    u64 native_handle { 0 };
    String label;
};

struct DisplayCaptureCommand;

// The display capture sessions of the browser, which the state machine of display_capture/mod.rs keeps by the rules
// it describes, and what reaches it from the processes: the requests of renderers, what each renderer's
// ScreenCaptureServer says, and the end of documents, pages and tabs. This carries out what the state machine decides.
class WEBVIEW_API DisplayCaptureManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    static DisplayCaptureManager& the();

    void did_request_display_capture(WebContentPage&, Web::HTML::CrossProcessId document_id, ScreenCapture::SelectionOptions, bool show_cursor, IPC::Reply<Variant<ScreenCapture::DisplayCaptureGrant, ScreenCapture::DisplayCaptureDenial>>);

    // The UI's answer to the choice that the tab's view was asked for, which is nothing when the user cancelled it. A
    // choice through the desktop's portal also settles whether the frames show the cursor, which the UI's does not.
    void display_capture_choice_answered(u64 view_id, u64 choice_id, Optional<DisplayCaptureChoice> const&, Optional<bool> shows_cursor = {});

    void source_selected(WebContentClient&, u64 session_id, ScreenCapture::SourceDescription const&);
    void selection_failed(WebContentClient&, u64 session_id, ScreenCapture::SelectionFailure);
    void session_ended(WebContentClient&, u64 session_id);
    // The renderer's ScreenCaptureServer is gone, as it ended or as its renderer did, and its sessions with it.
    void screen_capture_server_is_gone(WebContentClient&);

    // The page did not start capturing a session that it was granted, and is done with it.
    void did_fail_to_start_display_capture(WebContentPage&, u64 session_id);
    void document_did_go_away(WebContentPage const&, Web::HTML::CrossProcessId);
    void page_did_close(WebContentPage&);
    void tab_will_close(u64 view_id);
    // The user stops what the tab shares, and the selection or choice it waits for.
    void stop_sharing(u64 view_id);

    // What the tab shares, which is nothing while no session of its documents is live.
    Vector<ScreenCapture::SourceDescription> sources_shared_by(u64 view_id) const;

    // The live sessions that the page asked for, which tests act on.
    Vector<u64> live_sessions_of(WebContentPage const&) const;

private:
    DisplayCaptureManager();

    void handle(FFI::FfiDisplayCaptureEvent const&);
    void carry_out(Vector<DisplayCaptureCommand> const&);

#if defined(AK_OS_LINUX)
    void choose_through_screen_cast_portal(u64 view_id, u64 choice_id, ScreenCapture::SelectionOptions, bool show_cursor);
    void screen_cast_choice_answered(u64 view_id, u64 choice_id, ScreenCastPortal::Answer);
    void keep_screen_cast_session(u64 session_id, NonnullRefPtr<ScreenCastSession>);
    void source_taken_back(u64 session_id);
#endif

    FFI::FfiDisplayCapture& m_machine;
    Optional<IPC::Reply<Variant<ScreenCapture::DisplayCaptureGrant, ScreenCapture::DisplayCaptureDenial>>> m_selection_reply;

#if defined(AK_OS_LINUX)
    OwnPtr<ScreenCastPortal> m_screen_cast_portal;
    // What the portal answered a choice with, from its answer until the server is handed the chosen source.
    HashMap<u64, ScreenCastChoice> m_screen_cast_choices;
    // The portal's session behind each source that a server was handed, until the state machine releases the source.
    HashMap<u64, NonnullRefPtr<ScreenCastSession>> m_screen_cast_sessions;
#endif
};

}
