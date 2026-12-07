/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Weakable.h>
#include <LibGC/Root.h>
#include <LibWeb/HTML/Scripting/ScriptDebugger.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <WebContent/Forward.h>

namespace WebContent {

class DevToolsDebugger : public Weakable<DevToolsDebugger> {
    AK_MAKE_NONCOPYABLE(DevToolsDebugger);
    AK_MAKE_NONMOVABLE(DevToolsDebugger);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DevToolsDebugger(ConnectionFromClient&);
    ~DevToolsDebugger();

    void attach(PageClient&);
    void configure(PageClient&, WebView::DebuggerConfiguration);
    void detach(PageClient&);
    void interrupt(PageClient&);
    void resume(PageClient&, WebView::DebuggerResumeMode);
    void update_blackboxing(PageClient&, Utf16String, Vector<WebView::DebuggerBlackboxRange>, WebView::DebuggerBlackboxingOperation);
    ErrorOr<void> set_breakpoint(PageClient&, WebView::DebuggerBreakpointLocation, WebView::DebuggerBreakpointOptions);
    ErrorOr<void> remove_breakpoint(PageClient&, WebView::DebuggerBreakpointLocation const&);
    Vector<WebView::DebuggerEnvironment> environments_for_frame(PageClient&, u64 frame_id);
    ErrorOr<WebView::DebuggerEvaluationResult> evaluate_in_frame(PageClient&, u64 frame_id, Utf16View source_text);
    ErrorOr<WebView::DebuggerObjectProperties> properties_for_object(PageClient&, u64 object_id);

private:
    void handle_pause(Web::HTML::ScriptDebuggerPause const&);
    void emit_logpoint(PageClient&, Web::HTML::ScriptDebuggerPause const&, WebView::DebuggerBreakpointOptions const&);
    void update_exception_pause_mode();
    bool pause_is_blackboxed(PageClient&, Web::HTML::ScriptDebuggerPause const&) const;
    PageClient* paused_page_client(Web::HTML::ScriptDebuggerPause const&) const;
    void disable_if_unused();
    void schedule_disable_if_unused();
    void remove_breakpoints_for_page(Web::PageId page_id);

    struct BreakpointRegistration {
        WebView::DebuggerBreakpointLocation location;
        WebView::DebuggerBreakpointOptions options;
        u32 id { 0 };
    };

    struct BlackboxedSource {
        Utf16String url;
        WebView::DebuggerBlackboxState state;
    };

    ConnectionFromClient& m_client;
    HashTable<Web::PageId> m_attached_page_ids;
    HashMap<Web::PageId, WebView::DebuggerConfiguration> m_configurations;
    HashMap<Web::PageId, Vector<BreakpointRegistration>> m_breakpoints;
    HashMap<Web::PageId, Vector<BlackboxedSource>> m_blackboxed_sources;
    // NB: The frames of the paused stack, by the index that ScriptDebugger.h names them by.
    HashMap<u64, size_t> m_paused_frames;
    u64 m_next_environment_id { 1 };
    u64 m_next_frame_id { 1 };
    Optional<Web::PageId> m_paused_page_id;
    WebView::DebuggerResumeMode m_resume_mode { WebView::DebuggerResumeMode::Continue };
    bool m_resume_requested { false };
    bool m_is_handling_pause { false };
};

}
