/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibDevTools/Actors/DeviceActor.h>
#include <LibDevTools/Actors/ParentAccessibilityActor.h>
#include <LibDevTools/Actors/PreferenceActor.h>
#include <LibDevTools/Actors/ProcessActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/Connection.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsServer.h>

namespace DevTools {

static u64 s_server_count = 0;

ErrorOr<NonnullOwnPtr<DevToolsServer>> DevToolsServer::create(DevToolsDelegate& delegate, u16 port)
{
    // NB: A DevTools client can run script in any tab, and the protocol has no authentication, so only the local
    //     machine may connect.
    auto address = IPv4Address { 127, 0, 0, 1 };

    auto server = TRY(Core::TCPServer::try_create());
    TRY(server->listen(address, port, Core::TCPServer::AllowAddressReuse::Yes));

    return adopt_own(*new DevToolsServer(delegate, move(server)));
}

DevToolsServer::DevToolsServer(DevToolsDelegate& delegate, NonnullRefPtr<Core::TCPServer> server)
    : m_server(move(server))
    , m_delegate(delegate)
    , m_server_id(s_server_count++)
{
    m_server->on_ready_to_accept = [weak_self = make_weak_ptr<DevToolsServer>()] {
        if (!weak_self)
            return;

        if (auto result = weak_self->on_new_client(); result.is_error())
            warnln("Failed to accept DevTools client: {}", result.error());
    };
}

DevToolsServer::~DevToolsServer()
{
    notify_actors_connection_closed();
    m_is_shutting_down = true;
    m_server->on_ready_to_accept = {};

    if (m_connection) {
        m_connection->on_connection_closed = {};
        m_connection->on_message_received = {};
    }
}

Optional<u16> DevToolsServer::local_port() const
{
    return m_server->local_port();
}

void DevToolsServer::refresh_tab_list()
{
    if (!m_root_actor)
        return;

    HashMap<u64, TabDescription> open_tabs;
    for (auto& tab : delegate().tab_list())
        open_tabs.set(tab.id, move(tab));
    m_actor_registry.remove_all_matching([&](auto const&, auto const& actor) {
        auto* tab = as_if<TabActor>(*actor);
        if (!tab)
            return false;
        auto description = open_tabs.take(tab->description().id);
        if (!description.has_value()) {
            tab->did_unregister();
            return true;
        }
        tab->set_description(description.release_value());
        return false;
    });

    m_root_actor->send_tab_list_changed_message();
}

void DevToolsServer::unregister_actor(String const& name)
{
    if (m_is_shutting_down)
        return;

    Core::deferred_invoke([weak_self = make_weak_ptr<DevToolsServer>(), name] {
        if (!weak_self)
            return;
        if (auto actor = weak_self->m_actor_registry.take(name); actor.has_value())
            (*actor)->did_unregister();
    });
}

ErrorOr<void> DevToolsServer::on_new_client()
{
    // The client must be accepted even when one is already active; a pending connection left in the listen backlog
    // would cause the accept notifier to fire in a busy loop.
    auto client = TRY(m_server->accept());

    if (m_connection)
        return Error::from_string_literal("Only one active DevTools connection is currently allowed");

    m_did_notify_actors_connection_closed = false;
    m_is_closing_connection = false;
    m_connection = Connection::create(move(client));

    m_connection->on_connection_closed = [weak_self = make_weak_ptr<DevToolsServer>()] {
        if (weak_self)
            weak_self->close_connection();
    };

    m_connection->on_message_received = [weak_self = make_weak_ptr<DevToolsServer>()](auto message) {
        if (weak_self)
            weak_self->on_message_received(move(message));
    };

    m_root_actor = register_actor<RootActor>();

    register_actor<DeviceActor>();
    register_actor<PreferenceActor>();
    register_actor<ProcessActor>(ProcessDescription { .is_parent = true });
    register_actor<ParentAccessibilityActor>();

    return {};
}

void DevToolsServer::on_message_received(JsonObject message)
{
    auto to = message.get_string("to"sv);
    if (!to.has_value()) {
        m_root_actor->send_missing_parameter_error({}, "to"sv);
        return;
    }

    auto actor = m_actor_registry.find(*to);
    if (actor == m_actor_registry.end()) {
        m_connection->send_message(Actor::unknown_actor_error(*to));
        return;
    }

    auto type = message.get_string("type"sv);
    if (!type.has_value()) {
        actor->value->send_missing_parameter_error({}, "type"sv);
        return;
    }

    actor->value->message_received(*type, move(message));
}

void DevToolsServer::close_connection()
{
    dbgln_if(DEVTOOLS_DEBUG, "Lost connection to the DevTools client");

    if (m_is_shutting_down || m_is_closing_connection)
        return;
    m_is_closing_connection = true;

    Core::deferred_invoke([weak_self = make_weak_ptr<DevToolsServer>()] {
        if (!weak_self)
            return;

        weak_self->m_connection = nullptr;
        weak_self->notify_actors_connection_closed();

        weak_self->m_actor_registry.clear();
        weak_self->m_root_actor = nullptr;

        weak_self->m_delegate.did_close_devtools_connection();
    });
}

void DevToolsServer::notify_actors_connection_closed()
{
    if (exchange(m_did_notify_actors_connection_closed, true))
        return;

    Vector<NonnullRefPtr<Actor>> actors;
    actors.ensure_capacity(m_actor_registry.size());
    for (auto const& actor : m_actor_registry)
        actors.unchecked_append(actor.value);
    for (auto& actor : actors)
        actor->connection_closed();
}

}
