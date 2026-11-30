/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/kmalloc.h>

struct DBusMessage;

namespace WakeLock::Freedesktop {

// How a service is asked for an inhibition, and how it is told to lift it.
enum class InhibitCall : u8 {
    // Inhibit(s application_name, s reason) -> u cookie, then UnInhibit(u cookie).
    ApplicationNameAndReason,
    // org.gnome.SessionManager: Inhibit(s app_id, u toplevel_xid, s reason, u flags) -> u cookie, then Uninhibit(u cookie).
    GnomeSessionManager,
    // org.freedesktop.portal.Inhibit: Inhibit(s window, u flags, a{sv} options) -> o handle, then Close() on the handle.
    Portal,
};

struct InhibitService {
    char const* bus_name { nullptr };
    char const* object_path { nullptr };
    char const* interface_name { nullptr };
    InhibitCall call { InhibitCall::ApplicationNameAndReason };
    u32 flags { 0 };
};

static constexpr u32 gnome_session_manager_inhibit_suspend_flag = 4;
static constexpr u32 portal_inhibit_suspend_flag = 4;
static constexpr u32 portal_inhibit_idle_flag = 8;

constexpr InhibitService portal_service(u32 flags)
{
    return { "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Inhibit", InhibitCall::Portal, flags };
}

// Acquired and released from any thread, while everything else happens on the thread that the session bus is reached
// from. Outlives its owner until a service answers, so that an inhibition released early can still be lifted.
class Inhibition : public AtomicRefCounted<Inhibition> {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The services are asked in order until one takes the inhibition, and again whenever one of them appears on the
    // bus while none holds it.
    static NonnullRefPtr<Inhibition> acquire(ReadonlySpan<InhibitService>, StringView reason);

    void release();

    void did_change_name_owner(StringView name, StringView old_owner, StringView new_owner);
    void did_receive_portal_response(StringView sender, StringView request_handle, u32 response);

private:
    Inhibition(ReadonlySpan<InhibitService>, ByteString reason);

    void start();
    void stop();
    void ask_services_from_the_first();
    void ask_next_service();
    void did_receive_reply(size_t service_index, DBusMessage* reply);
    void lift();

    ReadonlySpan<InhibitService> m_services;
    ByteString m_reason;
    size_t m_next_service_index { 0 };
    bool m_awaiting_reply { false };
    bool m_ask_again_after_reply { false };
    bool m_released { false };

    Optional<size_t> m_holding_service_index;
    // The unique name of the process that took the inhibition, so that a restarted service never gets its release.
    ByteString m_holder_bus_name;
    u32 m_cookie { 0 };
    ByteString m_portal_request_handle;
};

}
