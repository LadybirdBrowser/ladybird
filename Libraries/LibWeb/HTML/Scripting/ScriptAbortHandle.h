/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <LibCore/Forward.h>
#include <LibIPC/Forward.h>
#include <LibWeb/Export.h>

namespace Web::HTML {

// NB: What stops the script of a VM, which the Rust bindings hold, in
//     Libraries/LibWeb/Bindings/Rust/src/html/script_interrupter.rs.
struct RustScriptInterrupter;

// What any thread can stop the script of an agent with, whatever that script is doing, including waiting in a nested
// event loop. It may outlive the agent, which it then has no effect on anymore.
class WEB_API ScriptAbortHandle final : public AtomicRefCounted<ScriptAbortHandle> {
public:
    // Only the agent's thread may create a handle, as it has to know the agent's VM and Core::EventLoop.
    static NonnullRefPtr<ScriptAbortHandle> create();

    ~ScriptAbortHandle();

    // Stops script on the agent's VM for good (see request_script_interrupt()), and fails the sync requests of its
    // thread, as script that waits for one is not running. Any thread may call this.
    void abort_script();

    // The agent's thread calls this before the VM goes away.
    void detach();

private:
    ScriptAbortHandle(RustScriptInterrupter&, NonnullRefPtr<Core::WeakEventLoopReference>, NonnullRefPtr<IPC::SyncRequestCanceller>);

    RustScriptInterrupter* m_interrupter { nullptr };
    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;
    NonnullRefPtr<IPC::SyncRequestCanceller> m_sync_request_canceller;
};

// Whether script on the VM of this thread was stopped.
WEB_API bool script_interrupt_requested();

// Stops script on the VM of this thread for good. Script unwinds past every handler, and every later attempt to run
// code fails at once.
WEB_API void request_script_interrupt();

}
