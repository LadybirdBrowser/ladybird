/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

namespace FFI {

struct DisplayCapture;
struct FfiDisplayCaptureCommand;
struct FfiDisplayCaptureEvent;

}

// The display capture sessions of the browser, which the state machine of display_capture/mod.rs keeps by the rules
// it describes, and what reaches it from the processes: the requests of renderers, what each renderer's
// ScreenCaptureServer says, and the end of documents, pages and tabs. This carries out what the state machine decides.
class WEBVIEW_API DisplayCaptureManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    static DisplayCaptureManager& the();

    void did_request_display_capture(WebContentPage&, u64 request_id, Web::HTML::CrossProcessId document_id, ScreenCapture::SelectionOptions, bool show_cursor);

    void source_selected(WebContentClient&, u64 session_id, ScreenCapture::SourceDescription const&);
    void selection_failed(WebContentClient&, u64 session_id, ScreenCapture::SelectionFailure);
    void session_ended(WebContentClient&, u64 session_id);
    // The renderer's ScreenCaptureServer is gone, as it ended or as its renderer did, and its sessions with it.
    void screen_capture_server_is_gone(WebContentClient&);

    // The page did not start capturing a session that it was granted, and is done with it.
    void did_fail_to_start_display_capture(WebContentPage&, u64 session_id);
    void document_did_go_away(Web::HTML::CrossProcessId);
    void page_did_close(WebContentPage&);
    void tab_will_close(u64 view_id);
    // The user stops what the tab shares, and the selection it waits for.
    void stop_sharing(u64 view_id);

    struct SharedSource {
        ScreenCapture::SurfaceKind kind;
        String label;
    };
    // What the tab shares, which is nothing while no session of its documents is live.
    Vector<SharedSource> sources_shared_by(u64 view_id) const;

    // The live sessions that the page asked for, which tests act on.
    Vector<u64> live_sessions_of(WebContentPage const&) const;

private:
    DisplayCaptureManager();

    void handle(FFI::FfiDisplayCaptureEvent const&);
    void carry_out(Vector<FFI::FfiDisplayCaptureCommand> const&);

    FFI::DisplayCapture& m_machine;
};

}
