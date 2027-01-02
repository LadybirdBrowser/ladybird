/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/JsonValue.h>
#include <AK/Noncopyable.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibDevTools/Forward.h>
#include <LibDevTools/RustFFI.h>

namespace DevTools {

// Owns the server, and answers it from the delegate. What the server asks for, and the JSON of it, is documented at the
// enumerators of FFI::HostCall, FFI::HostRequest and FFI::HostTopic.
class DevToolsHost : public Weakable<DevToolsHost> {
    AK_MAKE_NONCOPYABLE(DevToolsHost);
    AK_MAKE_NONMOVABLE(DevToolsHost);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DevToolsHost(DevToolsDelegate&);
    ~DevToolsHost();

    FFI::Server const& server() const { return *m_server; }

    void complete(FFI::WaitId, bool succeeded, StringView json_or_error_message);
    void send_event(FFI::SubscriptionId, StringView json, ReadonlyBytes = {});

private:
    class Arguments;
    struct Subscription {
        FFI::HostTopic topic;
        FFI::ViewId view;
        FFI::SubscriptionId id;
        // What the delegate gave, of the topics that it lets have many listeners.
        u64 listener_id { 0 };
    };

    ErrorOr<JsonValue> call(FFI::HostCall, FFI::ViewId, Arguments const&);
    void request(FFI::HostRequest, FFI::ViewId, FFI::WaitId, Arguments const&);
    void subscribe(FFI::HostTopic, FFI::ViewId, FFI::SubscriptionId);
    void unsubscribe(FFI::SubscriptionId);

    DevToolsDelegate& m_delegate;
    FFI::Server* m_server { nullptr };
    Vector<Subscription> m_subscriptions;
};

}
