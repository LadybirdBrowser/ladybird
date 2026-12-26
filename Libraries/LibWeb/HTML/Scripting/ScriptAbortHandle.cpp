/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibIPC/Connection.h>
#include <LibWeb/HTML/Scripting/ScriptAbortHandle.h>

namespace Web::HTML {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/script_interrupter.rs.
RustScriptInterrupter* web_html_create_script_interrupter();
void web_html_destroy_script_interrupter(RustScriptInterrupter*);
bool web_html_script_interrupter_interrupt(RustScriptInterrupter const*);
void web_html_script_interrupter_detach(RustScriptInterrupter const*);
bool web_html_script_interrupt_requested();
void web_html_request_script_interrupt();
}

NonnullRefPtr<ScriptAbortHandle> ScriptAbortHandle::create()
{
    auto sync_request_canceller = IPC::SyncRequestCanceller::create();
    sync_request_canceller->install_on_this_thread();
    return adopt_ref(*new ScriptAbortHandle(*web_html_create_script_interrupter(), Core::EventLoop::current_weak(), move(sync_request_canceller)));
}

ScriptAbortHandle::ScriptAbortHandle(RustScriptInterrupter& interrupter, NonnullRefPtr<Core::WeakEventLoopReference> event_loop, NonnullRefPtr<IPC::SyncRequestCanceller> sync_request_canceller)
    : m_interrupter(&interrupter)
    , m_event_loop(move(event_loop))
    , m_sync_request_canceller(move(sync_request_canceller))
{
}

ScriptAbortHandle::~ScriptAbortHandle()
{
    web_html_destroy_script_interrupter(m_interrupter);
}

void ScriptAbortHandle::abort_script()
{
    // NB: Script must stop first. A canceled sync request doesn't wait, so script that makes one in a loop would flood the
    //     browser process with requests until it stops.
    bool const script_was_interrupted = web_html_script_interrupter_interrupt(m_interrupter);
    m_sync_request_canceller->cancel();
    if (!script_was_interrupted)
        return;

    // NB: A nested event loop may be sleeping, with nothing to wake it up but this.
    if (auto event_loop = m_event_loop->take(); event_loop.is_alive())
        event_loop->wake();
}

void ScriptAbortHandle::detach()
{
    web_html_script_interrupter_detach(m_interrupter);
}

bool script_interrupt_requested()
{
    return web_html_script_interrupt_requested();
}

void request_script_interrupt()
{
    web_html_request_script_interrupt();
}

}
